# Releasing Njörun

The Home Assistant integration and firmware ship through the same versioned
GitHub Release. HACS installs the integration from the deterministic
`njorun.zip` asset. Firmware uses an Ed25519-signed manifest
(decision D7 in [plan 003](plans/003-d1001-ha-management.md); format in
[protocol 003](protocols/003-firmware-manifest.md)). The
[Release workflow](../.github/workflows/release.yml) builds, signs and publishes.
It has never run for real: it needs a signing key that only the owner can create.

## What the workflow does

Manual dispatch with an exact commit SHA, the channel (`stable` or `beta`), the
version and the hardware revision. It then:

1. **guard**: checks the SHA is a full lowercase hash, that the commit is on
   `main` (stable) or `develop` (beta), that the version fits the channel
   (`1.2.3` or `1.2.3-beta.4`), that the tag `v<version>` does not exist yet and
   that the commit has a successful `CI Success` check. A missing `develop`
   branch fails here.
2. **build**: the reusable [P4 build](../.github/workflows/p4-build.yml), the
   same two-clean-builds comparison and slot-size check as in CI, on that exact
   commit.
3. **publish** (protected environment `release`): stops at once if the secret
   `RELEASE_SIGNING_KEY` is absent, builds `factory.bin` and `app.bin` with the
   pinned `espflash`, writes and signs `manifest.json`, verifies the result with
   the repository's public keys, builds and verifies `njorun.zip`, and creates
   the GitHub Release (a prerelease for `beta`) with the integration archive,
   images, manifest and signature. It downloads the published HACS asset again,
   compares it byte-for-byte with the locally verified archive, verifies its
   release version and checks the release target commit.

The tool is `scripts/release/release.py` (`keygen`, `build`, `verify`). To check a
downloaded release:

```sh
uv run --locked python scripts/release/release.py verify --dir ./release \
  --hardware-revision 1 --partition-table experiments/p4-build/partitions.d1001.csv
```

The HACS packager is `scripts/release/hacs.py`. It takes only tracked regular
files below `custom_components/njorun`, stores them at the ZIP root with fixed
metadata, injects the release version into the archived `manifest.json` without
changing the source tree, and rejects extra or generated files. Build and verify
an archive locally with:

```sh
uv run --locked --no-dev python scripts/release/hacs.py build \
  --version 0.1.0-beta.1 --out ./njorun.zip
uv run --locked --no-dev python scripts/release/hacs.py verify \
  --version 0.1.0-beta.1 --archive ./njorun.zip
```

The root `hacs.json` selects this asset, requires Home Assistant 2026.11.0 or
newer, and hides the default branch. HACS therefore offers only immutable GitHub
releases. Before submitting Njörun for HACS default-store inclusion, publish a
full stable GitHub release after HACS and Hassfest pass; default listing is a
separate upstream pull request.

## One-time setup by the owner

1. Create the key pair on a trusted machine, outside the repository (the tool
   refuses a path inside it and refuses to overwrite):

   ```sh
   uv run --locked python scripts/release/release.py keygen --out ~/njorun-release-key.pem
   ```

   It prints the public key in base64 and its key ID. Create a second pair the
   same way for `next` and keep that private key offline, apart from the first.
2. Put the **public** keys into [`protocol/release-keys.json`](../protocol/release-keys.json)
   (`current` and `next`) and merge that through a pull request. This file is the
   build-time setting: the firmware (item 4 of #6), the integration and the
   installer page read their trusted keys from it.
3. In the repository settings create the environment `release` with required
   reviewers (and, once `main` and `develop` are protected, a deployment branch
   rule), then add the environment secret `RELEASE_SIGNING_KEY` with the **content**
   of the `current` private key file (PEM, including the BEGIN and END lines).
   Do not store it as a repository secret and never commit it.
4. Create the `develop` branch (and its protection) before the first beta.
5. For stable releases, release-please is not wired yet. Until it is, the
   maintainer passes the version it will name.

The first dispatch should be a `beta`, to qualify the complete release path
before a stable. HACS default-store submission waits for a stable release.

## Forks and self-built firmware

A fork replaces the two public keys in `protocol/release-keys.json` with its own,
creates its own `RELEASE_SIGNING_KEY` and signs its own releases. Nothing else is
tied to the project's key. Firmware built from the fork embeds the fork's keys and
so accepts only the fork's releases. The signature check is in the application,
not in the bootloader (no secure boot), so it protects the update path, not a
tablet in someone's hands.

## The integration

How Home Assistant discovers, caches and serves releases is in
[protocol 002](protocols/002-ha-management.md#firmware-updates-in-ha). The integration's
Python verifier is `custom_components/njorun/firmware_manifest.py`, run against the same
fixture. It ships a copy of the public keys, `custom_components/njorun/release-keys.json`:
copy `protocol/release-keys.json` over it whenever the keys change (a test fails
otherwise). A fork also changes `REPOSITORY` in `custom_components/njorun/firmware.py`.

## Current D1001 layout

`d1001-32m-2xota15` has two 15 MiB OTA slots and a 1.875 MiB LittleFS asset partition.
The 14 MiB layout cannot migrate through an application-only OTA: its second-slot and asset
addresses differ. Publish a factory artifact for USB migration, reset OTA selection metadata
and reinitialize the moved asset range while preserving NVS credentials unless the user
requested a reset. See [asset migration](assets.md#migration-from-the-14-mib-slot-layout).
CI derives image budgets from the CSV and checks that firmware, workflow and capability fixture
use the same layout identity. Recovery for smaller-flash devices is tracked separately in
[issue #132](https://github.com/metaneutrons/njorun/issues/132).

## What still needs the owner or later items

- The signing keys, the `release` environment and the secret (above).
- The CI path of `bootloader.bin`: `release/build/bootloader.bin` is taken from
  `scripts/flash-app.sh` and the Darwin build; the first CI run of the build
  workflow confirms it for the Linux build directory.
- The OTA slot decision (headroom, [#81](https://github.com/metaneutrons/njorun/issues/81)):
  a change needs a USB reflash and a new `partition_layout` ID.
- The hardware revision names the D1001 will report, and the C6 minimum firmware
  once a C6 image exists (the manifest carries `null` until then).
- The firmware's Rust verifier (`crates/management/src/firmware.rs`) runs against
  [`firmware-manifest.json`](../protocol/fixtures/firmware-manifest.json); the integration's
  verifier (item 6) is still open.
- The firmware reports the version it runs from `NJORUN_VERSION` at build time and falls
  back to the crate version. The release workflow passes the release version to the P4
  build (`version` input of `p4-build.yml`), so the installed firmware reports the version
  of the manifest; otherwise an install would end as `rolled_back`. The layout ID given to
  `release.py build` is the one in the header of `partitions.d1001.csv` and in
  `njorun_app_core::ota::PARTITION_LAYOUT`; tests pin all three.
- No image has been written to a tablet; nothing here is hardware evidence.
