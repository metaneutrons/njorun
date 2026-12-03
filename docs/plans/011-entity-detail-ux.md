# Domain-native entity detail UX

Decision state: implemented and qualified on 2026-11-15.
This plan refines the presentation layer delivered by plans 008–010. The entity catalog,
capability validation and Home Assistant service mappings remain the authoritative action
path.

## Baseline and outcome

The catalog recognizes 60 domains and the generic renderer reaches every catalog control.
Climate and media player have dedicated full-screen presentations; most other domains still
share a form-like detail sheet. A 60-domain portrait review at commit `4cac955` exposed four
systemic defects: the entity name is repeated below a generic Details header, raw or synthetic
fixture state is overemphasized, controls with different consequences receive equal visual
weight, and state-only/provider entities leave most of the screen empty.

The outcome is a domain-native detail system that gives every recognized domain an honest
information hierarchy while retaining one catalog/action implementation. Similar domains share
components and layout rules; a domain does not receive a bespoke service path.

## Requirements

- UX-1: The first row contains the entity icon, entity name, concise semantic state and close or
  back action. The body never repeats a generic Details title or raw state unnecessarily.
- UX-2: Every domain maps to one reviewed presentation family: toggle, trigger, measurement,
  numeric, choice, temporal/text, position, security, appliance, response collection,
  image/media or provider explanation.
- UX-3: The hero uses retained HA state and attributes only. Unknown, unavailable, stale and
  omitted data remain explicit; the UI never invents values, maps, forecasts, media or history.
- UX-4: Primary, secondary, destructive and configuration-bound actions have distinct visual
  priority. Redundant relative actions are suppressed when a direct slider or picker is present.
- UX-5: Forms, result lists and catalog service calls continue to use the shared typed control
  descriptors and dispatcher. Presentation filtering must not make a supported operation
  unreachable.
- UX-6: Configuration remains in Home Assistant. Provider-only domains explain the boundary and
  direct the user to a remote, script, Assist pipeline or integration as appropriate.
- UX-7: German and English, all five color families, light/dark, increased contrast, portrait,
  landscape and supported UI scales preserve readable hierarchy and 44-pixel touch targets.
- UX-8: The renderer qualification uses realistic domain states and attributes. It persists a
  named screenshot for every domain and checks specialized interaction paths and negative states.
- UX-9: Continuous values use sliders, discrete numeric steps use adjacent steppers, and central
  targets use a 3/4-circle dial where its spatial mapping remains intelligible. A range has two
  handles and a selected interval; forms and service rows never replace direct manipulation.

## Presentation families

1. **Toggle and trigger:** switch, input boolean, automation, scene, script, button and input
   button. A large state/action hero replaces raw state plus a full-width duplicate button.
2. **Measurement and presence:** sensor, binary sensor, device tracker, person, air quality,
   event, geolocation, zone and sun. A semantic value hero and bounded attributes replace empty
   state-only screens; history remains a typed result action where supported.
3. **Numeric and choice:** number, input number, counter, select and input select. Direct value,
   step controls and exact entry or one picker replace service-oriented button lists.
4. **Temporal and text:** text, input text, date, time, datetime, input datetime and timer.
   Localized value presentation and existing typed forms remain the editing path.
5. **Position and environment:** light, fan, cover, climate, humidifier, water heater and valve.
   Direct continuous controls are primary; discrete modes and advanced operations are secondary.
6. **Security and appliances:** lock, alarm, camera, vacuum, lawn mower, siren, remote and update.
   Consequence-aware controls, telemetry and explicit destructive actions replace uniform lists.
7. **Collections and providers:** weather, calendar, to-do, schedule, conversation, Assist
   satellite, STT, TTS, wake word, AI task, notify, image processing, infrared and radio
   frequency. Response-producing controls lead to bounded result views; read-only providers show
   an explanatory state rather than an empty screen.
8. **Media and image:** media player and image use their authenticated image/artwork transport
   and dedicated viewing hierarchy. Media never falls back to the generic control list.

## Delivery

### M1 — semantic view model and fixtures

Define one bounded presentation model shared by simulator and P4, map all 60 domains to a family,
derive localized hero/supporting values from retained attributes, and replace synthetic `on`
fixtures with realistic states. Acceptance: every domain has a non-empty family and honest hero;
unknown and unavailable counter-probes do not fabricate data.

### M2 — direct-control families

Implement the shared header, hero and direct toggle/trigger/numeric/choice/temporal components.
Collapse redundant relative controls while retaining exact entry and advanced forms. Acceptance:
pointer tests prove the primary action and direct value controls emit the unchanged catalog keys.

### M3 — device, security and environmental families

Implement consequence-aware lock/alarm/camera and appliance layouts plus position/environment
heroes. Reuse the climate and media full-screen views. Acceptance: only state-valid primary
actions are emphasized, danger actions remain reachable with explicit visual treatment, and all
capability subsets render without overlap.

### M4 — state, collection and provider families

Implement attribute summaries, honest empty states and response/result views. No unavailable map,
forecast, image, history or provider output is simulated. Acceptance: response actions render
loading/error/empty/result states; provider boundaries are localized and useful.

### M5 — qualification and rollout

Run focused renderer and pointer tests during development, then format, Clippy, workspace tests,
repository checks, the complete theme/orientation/scale screenshot matrix and optimized ESP32-P4
build. Inspect representative native macOS screens and flash only the exact qualified image.
Record image size, digest and any provider/hardware validation not proven by fixtures.

## Compatibility and risk

Entity IDs, settings, action keys, service calls and persisted catalog data remain unchanged. New
presentation fields are derived at runtime and are not persisted. The main embedded risk is RAM
and binary growth; image and result bounds remain unchanged, and M5 enforces the OTA slot budget.
The main UX risk is hiding a valid capability while collapsing redundant controls; every family
therefore keeps an advanced section backed by the original descriptor list and renderer tests
assert reachability.

## Qualification record

- All 60 catalog domains render from realistic states and attributes at 800 × 1280 portrait.
- Climate is additionally rendered in portrait and landscape across light, dark, orange-light
  and orange-dark appearances. The full palette/contrast matrix remains covered by the existing
  native renderer qualification.
- Media player controls, library, forms and queue actions pass the native state/palette matrix;
  full-screen layout and Mute/Unmute were also exercised in the macOS simulator.
- `cargo fmt --all -- --check`, workspace Clippy with warnings denied and
  `cargo test --workspace --all-features` pass.
- The optimized ESP32-P4 cross-build passes with the repository-pinned Rust nightly and ESP-IDF.
- No device was flashed as part of this plan; rollout remains a separate explicit operation.
