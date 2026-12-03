//! Compile and render the same embedded font path as firmware, with two root windows.
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
use slint::platform::{Platform, PlatformError, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize};
use std::rc::Rc;

#[allow(unsafe_code)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/font_probe.rs"));
}

struct TestPlatform(Rc<MinimalSoftwareWindow>);
impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

#[test]
fn imported_faces_survive_two_defaults_and_semibold_renders_distinctly() {
    let source = include_str!(concat!(env!("OUT_DIR"), "/font_probe.rs"))
        .split_whitespace()
        .collect::<String>();
    for weight in [400, 500, 600] {
        assert_eq!(
            source.matches(&format!("weight:{weight}u16")).count(),
            1,
            "each distinct imported face must be embedded exactly once"
        );
    }
    assert_eq!(source.matches(":sp::BitmapFont=sp::BitmapFont{").count(), 3);
    assert_eq!(
        source.matches("register_bitmap_font(").count(),
        6,
        "both exported windows must register all three shared faces"
    );

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = generated::FontProbe::new().unwrap();
    ui.show().unwrap();
    window.set_size(PhysicalSize::new(720, 300));
    let mut pixels = vec![Rgb565Pixel(0); 720 * 300];
    assert!(window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, 720);
    }));
    let coverage: Vec<u64> = pixels
        .chunks(720 * 100)
        .map(|row| {
            row.iter()
                .map(|p| {
                    u64::from((p.0 >> 11) & 31) + u64::from((p.0 >> 5) & 63) + u64::from(p.0 & 31)
                })
                .sum()
        })
        .collect();
    assert!(coverage[0] > 0);
    assert!(
        coverage[0] < coverage[1],
        "Medium must differ from Regular: {coverage:?}"
    );
    assert!(
        coverage[1] < coverage[2],
        "SemiBold must differ from Medium: {coverage:?}"
    );

    let directory =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/font-review");
    std::fs::create_dir_all(&directory).unwrap();
    let file = std::fs::File::create(directory.join("400-500-600.png")).unwrap();
    let mut encoder = png::Encoder::new(file, 720, 300);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    let bytes: Vec<_> = pixels
        .iter()
        .flat_map(|p| {
            [
                u8::try_from((p.0 >> 11) & 31).unwrap() * 8,
                u8::try_from((p.0 >> 5) & 63).unwrap() * 4,
                u8::try_from(p.0 & 31).unwrap() * 8,
            ]
        })
        .collect();
    writer.write_image_data(&bytes).unwrap();
}
