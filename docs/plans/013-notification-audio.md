# Firmware notifications and per-severity audio

Decision state: implemented and host-qualified, 2026-11-16. Extends plan 012 with the hardware
notification adapter and audio preferences agreed with Fabian in this chat.

## Accepted behavior

- The firmware uses the same notification center, session admission and Slint presenter as the
  simulator. Its worker confirms delivery only after UI admission. No replay after reconnect.
- Announcements remain at the top right beneath the notification indicator. The complete message
  is available in the scrollable center. A notification never repositions dashboard controls.
- HA configures a separate audio profile for info, success, warning, error and alarm: tone,
  volume (0–100), mode (`mute`, `once`, `interval_until_read`) and interval in seconds (1–86400).
- Repetition intervals are measured between playback starts. Playback never overlaps or builds an
  unbounded queue. Reading, removal, expiry or muting cancels the relevant sound. Higher-priority
  notices may interrupt lower-priority playback. Identical repeated notifications preserve read
  and playback state; changed content reopens the notice.
- All audio profiles initially use mute, preserving existing behavior after an upgrade. Alarms
  still wake the screen independently of whether their audio profile is muted.
- Five original synthesized tones are embedded with the firmware. No remote audio URL or speech
  synthesis is required for playback. The UI and network threads never wait for a complete clip.

## Hardware and storage

The D1001 uses an ES8311 mono codec and NS4150B amplifier. Seeed documents I2C1 GPIO20/21,
I2S MCLK/BCLK/WS/DOUT GPIO33/32/31/30, codec address 0x18 and amplifier enable at PCA9535
P13 (bit 11). Reuse the existing I2C bus and preserve all other power-expander bits.

The existing `reserve` data partition starts at 0x1e20000 and contains 0x1e0000 bytes,
1.875 MiB. Both OTA slots are 15 MiB under layout `d1001-32m-2xota15`. LittleFS mounts this partition at `/assets`; the versioned catalog, immutable hashed blobs and
staged uploads are specified in [asset storage](../assets.md). HA converts local uploads to
16 kHz mono signed 16-bit PCM, manages the library, synchronizes selected assets and reports
remaining upload capacity in bytes and seconds. Blank storage is initialized once; nonblank
unrecognized data is never automatically formatted. Future image assets will share the catalog
and capacity, with an explicit format/version extension.

## Verification

Host tests exercise the actual firmware notification adapter with shared Slint models, the real
session gate and display controller. A pinned ESP32-P4 cross-build verifies the complete board
integration. Core audio tests cover scheduling, priorities, repetition and cancellation. HA tests
cover profile migration, bounds, capability gating, nested edits and ACK-driven entity state.
Physical sound levels, codec output, amplifier behavior and touch cancellation require a D1001;
no such device is available to this task and no flash or live HA deployment is implied.

## Hardware sources

- [Seeed D1001 speaker guide](https://wiki.seeedstudio.com/driving_reterminal_d1001_speaker/)
- [Seeed D1001 reference sources](https://github.com/Seeed-Studio/reTerminal-D1001)

## Qualification results

- 430 workspace Rust tests pass, including actual firmware notification/storage/audio modules,
  shared software-rendered portrait/landscape fixtures, read/expiry cancellation and native UI.
- 289 HA integration tests and 30 release tests pass; strict Clippy, Ruff, formatting and
  repository validation pass.
- A disposable pinned HA 2026.11.0 instance passes integration setup, file-selector upload,
  FFmpeg conversion, signed WAV preview, unsigned-request rejection, rename and deletion.
- Actual FFmpeg conversion tests cover WAV, MP3, FLAC, OGG and AAC, malformed input and limits.
- The full ESP32-P4 cross-build succeeds with pinned codec and LittleFS dependencies. Release
  ThinLTO and a single codegen unit retain speed optimization while reducing the image footprint.
  `espflash save-image` produces 14,630,480 bytes, fitting the 15,728,640-byte OTA slot
  with 1,098,160 bytes remaining (6.98%). Future changes must recheck the image size.
- No device was flashed and no physical audio, display/touch or power-loss test was performed.

The HA library is accessible before a tablet is paired. Storage telemetry is session-scoped;
preflight refreshes it before each synchronization. Cache cleanup preserves current applied,
latest desired and unexpired in-flight configuration references. Configuration sends recheck
session identity and revision after asset uploads; unload cancels background cleanup tasks.

The 15 MiB layout revision was verified with a clean ESP32-P4 build and actual merged factory
image generation. The decoded factory partition table contains `ota_0` at `0x20000`, `ota_1`
at `0xf20000` (both `0xf00000` bytes), and `reserve` at `0x1e20000` (`0x1e0000` bytes).
The image contains erased OTA selection metadata. All 134 app-core tests, 19 CI-script tests
and 30 release tests pass, including layout identity, alignment, bounds and overlap checks.
Old-layout devices do not advertise the new OTA identity or mount the moved asset range.
Smaller-flash recovery and recovery self-update alternatives are tracked in
[issue #132](https://github.com/metaneutrons/njorun/issues/132).
