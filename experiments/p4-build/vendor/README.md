# Vendored build inputs

`i-slint-compiler/` is `i-slint-compiler 1.18.1` from crates.io. The firmware and host qualification
builds share these patches.

- The ordered character and import collections from [slint-ui/slint#13738](https://github.com/slint-ui/slint/pull/13738)
  keep glyph indices reproducible across clean builds.
- Embedded font paths track the selected face within each family. Exact duplicate font records share
  one resource, including across exported windows. Distinct faces, glyph coverage, sizes, metrics and
  bitmap pixels are preserved.
- The Rust generator packs the three rasterized project logo textures with lossless pixel runs. The
  renderer receives the original pixels and texture metadata from a cache populated on first access.
  `NJORUN_BRAND_RAW=1` produces uncompressed reference builds.

The changes are in `passes.rs`, `passes/embed_glyphs.rs`, `embedded_resources.rs` and `generator/rust.rs`.
The crate's `tests/` and `benches/` and their manifest entries were left out. Re-evaluate each patch
and run the [embedded-resource regressions](../../../crates/simulator/tests/fixtures/README.md)
when upgrading Slint.

`espidf.constraints.v6.1.txt` is the unchanged Espressif snapshot originally
served from <https://dl.espressif.com/dl/esp-idf/espidf.constraints.v6.1.txt>.
Its generator records `release/v6.1@baf4889fa2488afeff5210a53e16e7e3277b8b10`
and uv 0.13.7. Its SHA-256 matches the original qualification pin in
`../build.sh`. Keeping the snapshot here lets the build verify it before pip
reads it, independently of updates to Espressif's download URL.
