# Room navigation and climate UX

Decision state: implemented and qualified on 2026-11-14.
This follow-up preserves the media-player delivery in plan 009 and reuses its
validated action and theme infrastructure.

## Findings

The shared main view labels its header Home regardless of the active room and then
repeats the room/page title in a second row. Climate already has validated catalog
actions, but the UI exposes generic forms rather than a thermostat-specific interface.
Catalog completeness is therefore not equivalent to complete domain-specific UX.

The supplied HA screenshot demonstrates a coherent primary thermostat control,
large value, explicit adjustment buttons and secondary mode/preset controls.
The private living-room URL redirects this browser to a Kanidm login; its actual
contents have not been inspected. Recommendations below use the supplied screenshot,
the user's description, the local implementation and upstream HA source.

## Proposed design

1. Use one contextual page header: Home, Rooms, Favorites or the active room's name.
   Preserve Back/Home access and the connection/time cluster. Remove the duplicate
   content title; retain section headings only where they introduce actual sections.
2. Within a room, default to All. Add Lighting, Climate and Media as filters when
   relevant entities exist. Use sections with the same cards in All; selecting a
   filter changes the visible set, not the controls or their positions inside a card.
   Avoid a mandatory additional navigation level for rooms with only a few entities.
3. Give climate and media dedicated overview cards. Climate shows measured and target
   temperatures with explicit labels, operating action, and bounded minus/plus.
   Media shows thumbnail, title/artist and a prominent play/pause button. The same
   cards appear in favorites, mixed room views and category views.
4. Replace climate's generic primary detail form with a native thermostat view.
   Show room context and entity name, a large target value, circular adjustment and
   separate minus/plus buttons. Keep measured temperature and humidity distinct.
   Place operating mode and preset underneath, with fan, swing and other supported
   controls in a secondary area. Do not reproduce HA's configuration toolbar.

## Implementation constraints

- Reuse the validated catalog/service path; a new dial must not create an alternative
  unvalidated command path.
- Honor min/max/step, Celsius/Fahrenheit, single target and heat/cool target ranges.
- Separate selected HVAC mode from current action (heating, cooling, idle).
- Distinguish unavailable, unknown, stale, disabled, pending, rejected and unconfirmed.
  Never invent a measured temperature, silently show a minimum as an unknown target,
  or replay an adjustment after reconnect.
- Preserve touch scrolling without accidental temperature changes. Commit a drag on
  release and coalesce repeated step presses while retaining explicit pending feedback.
- Keep semantic heat/cool colors consistent across five families, both themes and
  increased contrast; convey status with text/icon as well as color.
- Configuration stays in HA: visibility, ordering, optional category overrides and
  choosing which sensors summarize a room. Derive sensible defaults from HA areas,
  domains and device classes; do not require duplicate tablet configuration.
- Use a single card implementation per domain across All and filtered views.

## Suggested delivery order and acceptance

1. Contextual headers and room/category state, preserving navigation and scroll position.
2. Climate and media overview cards with isolated primary action hit areas.
3. Thermostat detail view and all capability variants through existing catalog actions.
4. Native macOS qualification in portrait/landscape, all palette combinations and
   UI scales, including long names, absent sensors and offline/action feedback states.

Acceptance requires screenshots and pointer-action checks, not only catalog tests.

## Implementation evidence

- The shared simulator/P4 Slint view now uses contextual page headers, conditional
  All/Lighting/Climate/Media filters and identical specialized cards in All and
  filtered views.
- Climate data is derived without invented target values. Single targets and ranges
  retain the catalog's min/max/step validation, and unavailable or stale entities
  cannot be adjusted.
- The thermostat uses a continuous 240-degree track, a semantic progress arc and a
  visible touch point, plus separate step controls. HVAC modes and common presets are
  localized for display while their Home Assistant service values remain unchanged.
- Orange is a fifth independently selectable light/dark palette in the HA integration.
  All five palettes pass the automated contrast matrix, including increased contrast.
- Native macOS checks covered the 480×632 HiDPI minimum window and the target portrait
  and landscape sizes. Pointer checks opened the room/category/detail flow and changed
  the target temperature in both Orange Light and Orange Dark. Software-renderer tests
  cover single target, range, unknown, stale, palette and orientation variants.
- Two clean P4 cross-builds produced the same ELF (SHA-256
  `dc9b4b9939549ae0a8d725be15903be3dddb9c9f31e8a78c375c837b782a883b`).
  The OTA image is 12,964,592 bytes in a 14,680,064-byte slot, leaving 1,715,472
  bytes or 11.69% headroom. The P4 build applies an exact, fail-closed Slint 1.18.1
  `no_std` source fix so the continuous vector path is available on the software renderer.

## Upstream references inspected

- https://github.com/home-assistant/frontend/blob/dev/src/dialogs/more-info/controls/more-info-climate.ts
- https://github.com/home-assistant/frontend/blob/dev/src/state-control/climate/ha-state-control-climate-temperature.ts
- https://github.com/home-assistant/frontend/blob/dev/src/panels/lovelace/cards/hui-thermostat-card.ts
