<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/brand/wordmark-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="assets/brand/wordmark-light.svg">
  <img src="assets/brand/wordmark-light.svg" alt="Njörun" width="480">
</picture>

**Your home. Within reach.**

A native Home Assistant touchscreen companion, built with Rust for ESP32-P4.

[![CI](https://github.com/metaneutrons/njorun/actions/workflows/ci.yml/badge.svg)](https://github.com/metaneutrons/njorun/actions/workflows/ci.yml)
[![HACS validation](https://github.com/metaneutrons/njorun/actions/workflows/hacs.yml/badge.svg)](https://github.com/metaneutrons/njorun/actions/workflows/hacs.yml)
[![HACS: Custom](https://img.shields.io/badge/HACS-Custom-orange.svg)](https://www.hacs.xyz/)
[![Home Assistant 2026.11+](https://img.shields.io/badge/Home%20Assistant-2026.11%2B-41BDF5.svg?logo=home-assistant&logoColor=white)](https://www.home-assistant.io/)
[![IoT class: local push](https://img.shields.io/badge/IoT%20class-local%20push-brightgreen.svg)](custom_components/njorun/manifest.json)
[![Rust license: GPL-3.0-or-later](https://img.shields.io/badge/Rust-GPL--3.0--or--later-blue.svg)](LICENSE)
[![HA integration: Apache-2.0](https://img.shields.io/badge/HA%20integration-Apache--2.0-blue.svg)](LICENSES/Apache-2.0.txt)

</div>

---

Njörun is a native touchscreen companion for Home Assistant under active
development. The repository contains the shared Rust application core, a Slint
desktop simulator, an ESP32-P4 firmware target and a dedicated Home Assistant
integration. No supported tablet firmware or public product release is available
yet.

The Seeed reTerminal D1001 is the current hardware target. Its source includes
the native touchscreen application, first-start flow, Home Assistant dashboard,
panel management, persistent settings, notifications, media, audio, camera video
and signed OTA updates with boot rollback. These paths have different levels of
qualification; their presence in the source is not a release claim. The Guition
JC1060P470C-I-W-Y currently has simulator fixtures and remains a later hardware
port.

## Current status

| Area | Status |
| --- | --- |
| Host simulator and Home Assistant integration | Implemented and exercised by the disposable HA scenario and native renderer tests |
| D1001 dashboard, commissioning and management | Implemented; physical bring-up and acceptance remain in progress |
| D1001 media, microphone, speaker, live video and door intercom | Implemented in source; physical audio/video, AEC and real-camera qualification remain open |
| Signed OTA and rollback | Implemented in the integration and firmware; the first signed release and physical rollback qualification remain open |
| Recovery for smaller flash devices | Separate D1001 measurement prototype. Production boot and install behavior still require qualification |
| Public release and HACS default listing | Not published |

## Interface

These frames come from the actual Slint software renderer at the D1001 target
resolution. They use deterministic English fixture data rather than design
mock-ups.

<table>
  <tr>
    <td width="50%">
      <img src="docs/images/readme/rooms-light-landscape.png" alt="Rooms overview in the Njörun light theme">
    </td>
    <td width="50%">
      <img src="docs/images/readme/media-player-dark-landscape.png" alt="Full-screen media player in the Njörun dark theme">
    </td>
  </tr>
  <tr>
    <td align="center"><sub>Room overview · light · landscape</sub></td>
    <td align="center"><sub>Media player · dark · landscape</sub></td>
  </tr>
</table>

<p align="center">
  <img src="docs/images/readme/media-library-light-portrait.png" alt="Media library in the Njörun light theme" width="420">
  <br>
  <sub>Media library · light · portrait</sub>
</p>

## Capabilities

- Native room, favorites and mixed dashboards with adaptive portrait and
  landscape navigation. The entity catalog recognizes 60 Home Assistant domains
  and supplies domain-aware presentation, controls and service mappings. Exact
  controls remain capability- and attribute-dependent; Njörun does not render
  arbitrary Lovelace cards.
- Home Assistant-managed panel profiles, per-panel overrides, room and entity
  ordering, exclusions, names, icons, orientation, brightness, idle behavior,
  interface scale and accessibility preferences.
- Five independently selectable light and dark color families: Njörun,
  Graphite, Warm/Ember, Orange and Porcelain/Ink, plus increased contrast and
  reduced motion.
- Persistent first-start enrollment, local network configuration, encrypted
  management sessions, panel notifications, camera-based motion wake and signed
  OTA delivery through Home Assistant.
- On capable D1001 firmware: standard `media_player` and `assist_satellite`
  entities, microphone privacy controls, local doorbell and supplemental alarm
  sounds, finite and live media playback, camera live video and capability-gated
  door intercom. These audio/video paths are not yet physically release-qualified.

## Home Assistant integration

The Njörun integration is prepared for installation through HACS. Until the
first public release exists, add this repository only for development testing;
the default branch is deliberately not offered as an installable version.

[![Open this repository in HACS](https://my.home-assistant.io/badges/hacs_repository.svg)](https://my.home-assistant.io/redirect/hacs_repository/?owner=metaneutrons&repository=njorun&category=integration)

After a release is published:

1. Open the link above, or add `metaneutrons/njorun` as an Integration custom
   repository in HACS.
2. Install **Njörun**, restart Home Assistant, then choose **Settings → Devices
   & services → Add integration → Njörun**.
3. Follow the guided panel enrollment. Njörun uses one integration entry to
   manage all enrolled panels.

The release workflow is configured to attach `njorun.zip` to each Njörun GitHub
release. No such release has been published yet. The archive contains only the
integration files and receives a manifest version equal to the release tag;
firmware assets remain separate. The workflow builds and verifies the archive
reproducibly and excludes local caches and untracked files. A HACS default-store
listing is a later submission after the first stable release and is not implied
by this setup.

## Project plan

The [embedded Home Assistant blueprint](docs/plans/001-embedded-ha-blueprint.md)
is the architectural baseline, not a current implementation ledger. Later
delivery plans record accepted changes such as the
[panel UX](docs/plans/007-panel-ux.md),
[entity details](docs/plans/011-entity-detail-ux.md),
[notifications](docs/plans/012-header-and-notifications.md) and
[D1001 audio/video](docs/plans/009-d1001-audio.md).
[Repository standards](docs/repository-standards.md) describe current checks
and remaining release gates.

## Host development

The [host implementation plan](docs/plans/002-host-vertical-slice.md) tracks simulator
enrollment, shared profiles, real HA controls and recovery. With Rust, uv and
Docker available, build the simulator and live UI probe, then run the disposable
HA scenario:

```sh
cargo build -p njorun-simulator --all-features --example live_ui --bin njorun-simulator --locked
uv run --locked python experiments/vertical-slice/qualify.py
```

The scenario creates its own temporary HA instance and does not use your
household installation. Enrollment, shared profiles, native HA configuration,
a real Slint light action, restart/reload recovery, peer rejection and revocation
pass locally. A clean combined run enforces at least 90% application line
coverage. The scenario has passed on Linux CI for its recorded qualification
revision; later changes require fresh CI evidence. Physical tablet qualification
remains separate. For the standalone simulator without qualification helpers,
use `cargo build -p njorun-simulator --locked`.

The dashboard header shows the host’s active default network when identifiable
(Wi-Fi strength or Ethernet), HA connection status and local time. Tap the HA
icon to inspect the connection. A pulsing server icon indicates reconnection.

The [panel UX overhaul](docs/plans/007-panel-ux.md) defines the visual system.
Five color families (Njörun, Graphite, Warm/Ember, Orange and Porcelain/Ink) can
be chosen independently for light and dark appearance in Home Assistant.
Increased contrast, reduced motion, panel-specific names and room icons are
separate preferences.
The bundled Inter typeface keeps simulator and firmware typography consistent.
Control-card bodies open details; their explicit power buttons toggle devices.
Scene cards run their action, while measurement cards open their details.

The header names the active view and elides long titles. Low landscape layouts
use a 60 px header so three paginated card rows fit at 960 × 600 without
shrinking text or touch targets. Portrait keeps its existing header heights and
navigation. The simulator and firmware share a
[notification center](docs/notifications.md) that shows local warnings and HA
automation messages without moving cards; `njorun.notify` and
`njorun.dismiss_notification` address capable panels. D1001 notification audio
is configured per severity in HA, including repeat intervals and converted
custom sounds. Its [asset partition](docs/assets.md) reports free bytes and
remaining audio seconds.

The D1001 audio endpoint also exposes media playback, pause/resume, seek where
the source permits it, volume, mute, Assist capture and output, a local doorbell
and a supplemental emergency signal. Camera details can negotiate bounded live
video; an explicitly configured camera can additionally offer capability-gated
talkback. Camera video and intercom suspend motion wake while active. Physical
audio/video behavior, AEC and intended-camera interoperability still require
qualification; the emergency signal is not a certified fire alarm.

The D1001 32 MiB flash layout uses two 15 MiB OTA slots and a 1.875 MiB asset partition
(`d1001-32m-2xota15`). Migration from the earlier 14 MiB layout requires a full USB/factory
reflash; see [asset migration](docs/assets.md#migration-from-the-14-mib-slot-layout).
The [recovery prototype](experiments/recovery-build/README.md) measures a separate
16 MiB layout. The standard D1001 build uses the 32 MiB layout.

For a visual review, render the dashboard with fixture data. The PNGs cover
rooms, favorites, mixed views, details, feedback, cached offline states, empty
favorites, binary sensors and a room with more tiles than one screen holds
(pages, indicator and the strip of the neighbouring page) across the two display
sizes, orientations and themes. Representative frames also cover every curated
colour scheme in light and dark mode and the 75, 150 and 200 percent size limits.

```sh
cargo run -p njorun-simulator --features qualification --example preview --locked -- target/card-review
```

The simulator is a native desktop executable on macOS and Linux. Linux uses
X11 or XWayland for an interactive window. To debug touch handling without HA,
run the native pointer test in a debug build:

```sh
cargo test -p njorun-simulator --features qualification --test native_interactions --locked
```

On macOS, open fresh portrait and landscape host-simulator first-run fixtures
with:

```bash
python3 scripts/run-first-start-demo.py
```

The fixture keeps Wi-Fi and browser approval deterministic for visual review.
Run the host simulator's real discovery, PKCE browser login and HA-backed room
dashboard with:

```bash
cargo run -p njorun-simulator --features qualification --example first_run --locked -- portrait target/first-run-live.json live
```

The simulator live flow discovers `_home-assistant._tcp.local.` installations
and retains only non-secret setup progress in the state file. HA tokens are
written to a separate private credentials file next to it. This browser-assisted
host flow is not the D1001 enrollment path.

For interactive debugging with an enrolled simulator, build with `cargo build
-p njorun-simulator --locked` and launch `target/debug/njorun-simulator` under
LLDB or GDB. Pass `run --credentials FILE --state-dir DIR` using the provisioned
private credentials and a writable state directory. The disposable scenario
creates its own credentials and removes them on exit. The dashboard, display
policy and HA client run as ordinary host code. The P4 uses a separate target.

The [ESP32-P4 target](experiments/p4-build/README.md) compiles the complete D1001
application with pinned Rust, ESP-IDF and managed-component inputs. It includes
display and touch adapters, commissioning, the HA dashboard and management
session, persistent state, notifications, OTA, motion wake, audio and video.
Reproducible cross-build and slot-size checks are compile evidence; they do not
replace physical acceptance. Display/touch/network bring-up, power-loss rollback,
audio/video performance, AEC and real-camera interoperability retain separate
hardware gates. See the [qualification record](experiments/p4-build/qualification.md),
which must be updated whenever new physical evidence is accepted.

The current D1001 enrollment flow is documented in the
[tablet-first pairing plan](docs/plans/004-tablet-first-pairing.md). The tablet
announces itself to the integration, an administrator compares the displayed
code and approves it, and the encrypted grant plus management identity are
persisted on the tablet. The older
[pairing protocol candidate](docs/protocols/001-pairing-bootstrap.md) remains a
lower-level cryptographic reference rather than the current first-enrollment
workflow. See [CONTRIBUTING](CONTRIBUTING.md) for reproducible checks and the
[reference evidence](docs/research/001-reference-evidence.md) for feasibility
findings.

## License

Njörun is copyright © 2026 Fabian Schmieder. Project-owned Rust, Slint and
embedded firmware sources are licensed under GPL-3.0-or-later. The Home
Assistant integration in `custom_components/njorun` is licensed under
Apache-2.0. See the [license scope](LICENSES/README.md) and complete license
texts for details. Third-party files retain their own licenses.
