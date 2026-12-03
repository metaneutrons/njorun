# Embedded-resource regression fixtures

`font_probe.slint` exercises multiple imported faces and two exported windows.
`brand_probe.slint` displays the three canonical `assets/brand/*.svg` textures against light
and dark backgrounds at 1× and 2× dimensions.

The four `brand-{dark,light}-{1,2}x.png` files are intentionally versioned **test references**,
rendered with the pinned compiler's original uncompressed texture path. They are not production
assets or build outputs. `embedded_brand.rs` compares decoded RGB pixels, not PNG file metadata,
and also requires exactly three lazy compressed caches in an ordinary test build.

After an intentional source-artwork/compiler-rasterization change, regenerate raw references:

```sh
NJORUN_BRAND_RAW=1 NJORUN_CAPTURE_BRAND_REFERENCE=1 \
  cargo test -p njorun-simulator --features embedded-resources --test embedded_brand --locked
```

Then test the default compressed path without either environment variable:

```sh
cargo test -p njorun-simulator --features embedded-resources --test embedded_brand --locked
```

Reference capture refuses compressed output so a faulty decoder cannot bless its own pixels.
Runtime re-renders and diffs are under `target/brand-review/`. Original brand artwork and
fixture code use the project's GPL-3.0-or-later license.
