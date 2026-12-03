# Full-screen media player

Decision state: implementation authorized by Fabian on 2026-11-14 after interactive design review.
Tracking: local implementation; GitHub publication is not part of this request.

## Outcome and boundaries

Replace generic media details with a dedicated player on the shared simulator/P4 Slint UI.
Home Assistant remains the source of capabilities, authoritative state, configuration,
library contents and playback destinations. Saved-playlist editing and universal queue
enumeration are not provided by HA's generic media-player interface.

## Design contract

- At 1280 × 800, use 40 px outer margins, a 520 px square cover and a 64 px column gap.
- At 800 × 1280, use 32 px outer margins and a centered 480 px square cover.
- Center a 104 px play/pause button with a 44 px icon between symmetric track buttons.
- Keep the progress rail and time labels aligned with both edges of the metadata column.
- Volume uses a visible 56 px mute button, 16 px gaps, and a fixed 56 px percentage slot.
  Muting preserves volume. Sliders have 56 px touch targets and 8 px visible tracks.
- Existing five color families, independent light/dark choices, increased contrast and
  reduced motion apply through shared palette tokens. Device configuration remains in HA.
- Larger UI scales shrink artwork first and permit content scrolling without losing Back
  or access to playback. Long labels must not overlap controls.
- Library navigation, search, source selection, grouping and advanced actions remain
  reachable. Playback remains accessible while viewing query results.
- Unknown metadata is not zero/false. Unknown duration must not create a false seek range.
- Preserve playing, paused, buffering, idle, off, unknown, unavailable, stale, disabled,
  pending, rejected and unconfirmed states. Do not replay commands on reconnect.
- Artwork is bounded and authenticated; a track change must not relabel stale artwork.

## Delivery and acceptance

### M1 — player and authoritative state

- M1-A1: Native renders match reference geometry in both orientations; long metadata and
  missing metadata have no overlapping controls.
- M1-A2: Pointer and accessibility controls emit existing validated HA actions, respect
  capabilities and disabled/pending state, and preserve volume through mute changes.
- M1-A3: Unknown values, no seek support, missing duration and missing artwork are honest.

### M2 — library and secondary functions

Depends on M1.

- M2-A1: Browse, back, root and search use bounded provider results and expose loading,
  empty, failure and omission states; playable containers retain a separate play action.
- M2-A2: Playback remains available during browsing. Source, sound mode, repeat, shuffle,
  grouping, queue actions and advanced playback stay capability-gated and reachable.

### M3 — qualification

Depends on M1 and M2.

- M3-A1: Render both orientations, four families, light/dark and both contrast levels;
  exercise all playback states, long metadata and relevant UI scales.
- M3-A2: Run focused core/native UI tests, workspace checks and the shared P4 cross-build.
- M3-A3: Inspect the native macOS simulator and record actual interaction evidence.
  Software-rendered fixtures and physical/provider tests are distinct evidence.

## Compatibility and risks

No HA settings migration is required. Preserve validated action keys and existing generic
entity controls. Library responses and images remain bounded for embedded memory. Query
failures must not block heartbeats or retain an endless loading state. Hardware memory
and real-provider performance remain separate from deterministic rendering checks.

## Qualification evidence (2026-11-14)

- Workspace tests excluding the visual matrix: 392 passed using
  `cargo nextest run --workspace --all-features --locked -E 'not binary(player_visuals)'`.
- Native touch and shared entity-control integration tests were also rerun after the
  layout changes. Both passed.
- `player_visuals` produces 752 native software-rendered frames: 15 playback/metadata
  states, four library states, three secondary pages and the queue menu across all
  four families, light/dark, contrast levels and both orientations, plus 16 scale frames.
  Pointer checks cover play/pause, mute, volume, seeking and opening the queue menu.
  Pixel assertions guard the progress rail boundaries and long-title overflow.
- The macOS `player_demo` window was manually operated: pause, mute without changing
  volume, library navigation/back, search keyboard, queue menu, source selection and
  grouping. The final cover masks, footer alignment and contained queue dialog were
  inspected in the native window.
- The P4 cross-build uses the same Slint player and control adapter. Its OTA image is
  12,322,128 bytes against a 14,680,064-byte slot (16.06% headroom).
- Local review images are in `target/player-review`; the interactive fixture can be
  launched with `cargo run -p njorun-simulator --example player_demo --locked`.

These checks use deterministic provider fixtures. They do not establish real-provider
compatibility, physical-panel memory/performance or successful playback on a real device.
External thumbnail hosts remain outside the existing same-origin image policy.
