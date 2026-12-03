# Device assets and sound transfer

The D1001 keeps user assets in the existing `reserve` data partition (offset `0x1e20000`, size
`0x1e0000`, 1.875 MiB). Both OTA slots are 15 MiB under layout `d1001-32m-2xota15`. LittleFS
mounts it at `/assets`. Only an entirely erased partition is formatted automatically; unknown
nonblank data is left intact and reported as unavailable. An unsupported catalog version is
also left intact; status/asset commands fail instead of replacing it.

## Migration from the 14 MiB slot layout

This layout change requires a full USB/factory reflash, not an application-only OTA. The second
OTA slot and the asset partition move; the asset partition shrinks from 3.875 to 1.875 MiB.
Back up custom sounds in HA and reinitialize/re-upload device assets after migration. Stale
asset bytes must be erased as part of the migration; firmware never reformats nonblank unknown
data automatically. Preserve NVS identity/credentials unless an explicit factory reset is
intended, and reset OTA selection metadata so the old second-slot offset is not reused.
Follow the factory installer procedure; do not overwrite the table while booting the old layout.
New firmware refuses OTA capability and asset mounting when the actual partition bounds do not
match the new layout. The release layout ID and CSV digest also prevent an ordinary OTA from
being advertised as a partition migration. The 1.875 MiB raw asset pool represents at most about
59 seconds of additional PCM after the 64 KiB reserve, before filesystem overhead and existing
assets; HA reports actual capacity rather than assuming that upper bound.

## Versioned layout

```text
/assets/v1/
  catalog.json
  blobs/<sha256>.pcm
  staging/<asset-id>.part
```

The catalog is the authoritative set of committed assets:

```json
{"version":1,"assets":[{"id":"f206...","kind":"audio","format":"pcm_s16le_16000_mono","bytes":32000,"sha256":"64-lowercase-hex-digits"}]}
```

IDs contain 1–48 ASCII letters, digits, underscores or hyphens. HA derives IDs from the first
32 hexadecimal characters of the converted content's SHA-256. The full hash validates every
commit and playback read. Sound blobs are immutable; catalog replacement is atomic after the
blob is flushed. A failed replacement retains the previous catalog. Pending uploads and
unreferenced recognized blobs are removed on a new session; an upload also expires after
120 seconds without a valid chunk. Unknown files are not garbage-collected.

Version 1 accepts at most 32 audio assets, each 2–960000 even bytes (maximum 30 seconds). The
catalog separates `kind` and `format` so a later schema extension can admit image/background
assets with dimensions and encoding metadata. That extension must retain unknown/newer schemas
without reformatting; version 1 deliberately rejects types it cannot validate. Display labels
stay in HA's library, while device playback references stable IDs. User assets do not belong
inside either OTA image, and built-in firmware sounds do not consume this partition.

## Encrypted management protocol

The existing pairing/Noise session offers live part `sounds` only for mounted asset storage.
Capabilities `asset_storage: true` and `notification_audio: true` are independent: a failed
mount must not disable embedded tones. Commands use the existing command envelope, a unique
`command_id`, an expiry at most ten seconds away, and `command_result`. Duplicate IDs, wrong
order, invalid offsets, malformed base64 and checksum mismatches are rejected.

| Command | Exact value fields |
| --- | --- |
| `sound_status` | `{}` |
| `sound_begin` | `id`, `bytes`, `sha256` |
| `sound_chunk` | `id`, `offset`, `data` (base64, at most 2048 decoded bytes) |
| `sound_commit` | `id` |
| `sound_delete` | `id` |

Only one staged upload exists per session. Chunks are sequential and contain complete 16-bit
samples. Before begin, firmware requires the complete clip size plus a 65536-byte filesystem
reserve. The complete blob is hashed and committed before success is returned. Asset operations
report current storage before their command result; unchanged periodic reports are suppressed.

```json
{"type":"asset_status","format_version":1,"total_bytes":4063232,"used_bytes":131072,"free_bytes":3932160,"upload_free_bytes":3866624,"max_sound_bytes":960000,"pcm_bytes_per_second":32000,"sounds":[]}
```

Numbers above are illustrative; actual filesystem capacity/usage comes from LittleFS. HA keeps
status bound to the active authenticated session, marks storage sensors unavailable on disconnect,
and refreshes status before preflight. Remaining seconds equal `floor(upload_free_bytes / 32000)`.
Other asset types will reduce the same free pool. Replacement requires temporary headroom for
the new blob as well as the old, so HA preserves the currently applied set until its replacement
configuration is acknowledged. No upload modifies firmware slots, pairing keys or network settings.

## HA library and conversion

HA stores a per-entry converted library in `njorun_assets/<entry-id>/`, using atomic catalog and
PCM writes. The upload handler consumes HA's temporary upload in its executor. FFmpeg uses a
fixed audio demuxer allowlist, local-file/pipe protocols, a 30-second process timeout and bounded
input/duration. Original uploads are not retained. A signed, authenticated, short-lived preview
URL wraps verified PCM in a WAV header for the HA browser. Deletion checks every profile, sparse tablet override and applied/pending configuration; the authoritative library and current applied/desired profiles drive
on-device cache reconciliation, including after an offline interval.

Host qualification covers actual codec conversion, strict schemas, corruption, failed and
interrupted writes, replay/session cancellation, storage preflight, cache reconciliation and
playback cancellation. A successful firmware cross-build verifies API linkage; physical sound,
flash endurance and power-loss behavior still require board qualification.

Run `uv run --locked python scripts/audio/qualify_ha.py` for the disposable real-HA sound-library
probe. It uses the repository-pinned HA image, creates random local-only Docker resources,
checks normalized preview parameters and rejects unsigned access, then removes its own container
and volume. It does not pair, flash or contact a physical tablet.
