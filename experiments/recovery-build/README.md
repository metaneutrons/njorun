# D1001 recovery firmware prototype

This ESP32-P4 prototype measures the cost of a small recovery application for
[issue #132](https://github.com/metaneutrons/njorun/issues/132). It uses the D1001
display, touch and Wi-Fi adapters, reads saved Wi-Fi settings, shows published
GitHub releases and verifies signed firmware manifests.

The measurement partition table has one recovery application and no main
application partition. The linked installer checks the signed layout, partition
table digest and destination before erasing an image. The measurement layout
provides no destination, so it cannot install a main image. Production recovery
boot selection, self-update, fallback network setup and interrupted-write
qualification remain open.

From the repository root, with the [P4 build prerequisites](../p4-build/README.md)
and pinned `espflash`:

```sh
./experiments/p4-build/build.sh
./experiments/recovery-build/build.sh
python3 experiments/recovery-build/measure.py --output target/recovery-review/budget.json
```

CI checks the Rust tests and compares two clean recovery cross-builds. The
budget report measures the exported ESP images with a 16 MiB flash header,
enforces a 2 MiB limit on the recovery image and records the space remaining
for the main application and assets. The release workflow packages the
standard D1001 firmware separately.

The committed bitmap fixtures derive from the Njörun mark and the bundled
[Inter font](../../assets/fonts/README.md). Regenerate them with:

```sh
uv run --no-project --with pillow==12.0.0 python experiments/recovery-build/generate-assets.py
```
