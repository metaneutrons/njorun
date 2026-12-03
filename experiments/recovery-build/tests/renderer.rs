//! Exercise the firmware's exact framebuffer renderer without board access.
use njorun_recovery_probe::{Release, display::Canvas};
#[test]
fn recovery_status_and_release_selection_render_within_the_portrait_frame() {
    let releases: Vec<_> = (0..6)
        .map(|i| Release {
            tag: format!("v0.{}.0-beta.1", i + 1),
            manifest: String::new(),
            signature: String::new(),
            assets: Vec::new(),
        })
        .collect();
    let mut pixels = vec![0; 800 * 1280];
    let mut canvas = Canvas {
        pixels: &mut pixels,
    };
    canvas.show("Signature valid\nConfirm compatible image", &releases, true);
    assert_ne!(canvas.pixels[400 * 800 + 40], 0x08e4);
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/recovery-review");
    std::fs::create_dir_all(&root).unwrap();
    let mut image = b"P6\n800 1280\n255\n".to_vec();
    for pixel in canvas.pixels.iter().copied() {
        image.extend_from_slice(&[
            (((pixel >> 11) as u32) * 255 / 31) as u8,
            (((pixel >> 5) & 63) as u8) * 4,
            ((pixel & 31) as u8) * 8,
        ]);
    }
    std::fs::write(root.join("recovery.ppm"), image).unwrap();
}
