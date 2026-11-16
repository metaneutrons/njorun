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

Njörun is a touchscreen companion for Home Assistant under development.
The repository contains a native Rust simulator, dashboard/application core,
and an experimental Home Assistant integration. End-to-end qualification is
in progress; no supported tablet firmware or product release is available.

The design targets a native Rust application on ESP32-P4, using ESP-IDF. The
Seeed reTerminal D1001 is the first hardware target; the Guition
JC1060P470C-I-W-Y is a later port. Planned capabilities include a native
touchscreen interface, a dedicated Home Assistant integration, and signed
firmware updates with automatic rollback.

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

Each GitHub release carries `njorun.zip`, containing only the integration files
and a manifest version equal to the release tag. Firmware assets remain separate.
The release workflow builds and verifies the archive reproducibly; it never
packages local caches or untracked files. A HACS default-store listing is a later
submission after the first stable release and is not implied by this setup.

## Project plan

The [embedded Home Assistant blueprint](docs/plans/001-embedded-ha-blueprint.md)
is the source of truth for scope, decisions, dependencies, and acceptance
criteria. Its linked epic and milestone issues record execution state and
evidence. [Repository standards](docs/repository-standards.md) describe the
current checks and deferred implementation gates.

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
pass locally. A clean combined run enforces at least 90% application line coverage.
The host scenario also passes on Linux CI. Physical tablet qualification remains open. For the standalone simulator without qualification
helpers, use `cargo build -p njorun-simulator --locked`.

The dashboard header shows the host’s active default network when identifiable
(Wi-Fi strength or Ethernet), HA connection status and local time. Tap the HA
icon to inspect the connection. A pulsing server icon indicates reconnection.

The [panel UX overhaul](docs/plans/007-panel-ux.md) defines the visual system.
Four colour families (Njörun, Graphite, Warm/Ember and Porcelain/Ink) can be chosen
independently for light and dark appearance in Home Assistant. Increased contrast,
reduced motion, panel-specific names and room icons are separate preferences.
The bundled Inter typeface keeps simulator and firmware typography consistent.
Control-card bodies open details; their explicit power buttons toggle devices.
Scene cards run their action, while measurement cards open their details.

The header names the active view and elides long titles. Low landscape layouts use a 60 px
header so three paginated card rows fit at 960 × 600 without shrinking text or touch targets.
Portrait keeps its existing header heights and navigation. The simulator and firmware share a
[notification center](docs/notifications.md) shows local warnings and HA automation messages
without moving cards; `njorun.notify` and `njorun.dismiss_notification` address capable panels.
D1001 audio is configured per severity in HA, including repeat intervals and converted custom
sounds. Its [asset partition](docs/assets.md) reports free bytes and remaining audio seconds.

The D1001 32 MiB flash layout uses two 15 MiB OTA slots and a 1.875 MiB asset partition
(`d1001-32m-2xota15`). Migration from the earlier 14 MiB layout requires a full USB/factory
reflash; see [asset migration](docs/assets.md#migration-from-the-14-mib-slot-layout).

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

On macOS, open fresh portrait and landscape first-run fixtures with:

```bash
python3 scripts/run-first-start-demo.py
```

The fixture keeps Wi-Fi and browser approval deterministic for visual review.
Run the real discovery, PKCE browser login and HA-backed room dashboard with:

```bash
cargo run -p njorun-simulator --features qualification --example first_run --locked -- portrait target/first-run-live.json live
```

The live flow discovers `_home-assistant._tcp.local.` installations and retains
only non-secret setup progress in the state file. HA tokens are written to a
separate private credentials file next to it.

For interactive debugging with an enrolled simulator, build with `cargo build
-p njorun-simulator --locked` and launch `target/debug/njorun-simulator` under
LLDB or GDB. Pass `run --credentials FILE --state-dir DIR` using the provisioned
private credentials and a writable state directory. The disposable scenario
creates its own credentials and removes them on exit. The dashboard, display
policy and HA client run as ordinary host code. The P4 uses a separate target.

A separate [ESP32-P4 target](experiments/p4-build/README.md) compiles the shared
application core and the initial D1001 display adapter with pinned Rust,
ESP-IDF and managed-component inputs. Historical app-core-only builds were
byte-identical across two clean Linux runs; the changed board target requires
fresh CI evidence. Display hardware, touch, networking and on-device application
behavior remain unqualified. See its
[qualification record](experiments/p4-build/qualification.md).

The [pairing protocol candidate](docs/protocols/001-pairing-bootstrap.md) tests
mutual authentication and encrypted messages with pre-established peer keys.
It does not implement first enrollment, USB transport or persistent device storage.
See [CONTRIBUTING](CONTRIBUTING.md) for reproducible checks and the
[reference evidence](docs/research/001-reference-evidence.md) for feasibility findings.

## License

Njörun is copyright © 2026 Fabian Schmieder. Project-owned Rust, Slint and
embedded firmware sources are licensed under GPL-3.0-or-later. The Home
Assistant integration in `custom_components/njorun` is licensed under
Apache-2.0. See the [license scope](LICENSES/README.md) and complete license
texts for details. Third-party files retain their own licenses.
