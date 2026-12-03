//! Regression snapshots of all three original brand textures through the firmware renderer.
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PlatformError, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize, Rgb8Pixel};
use std::rc::Rc;
#[allow(unsafe_code)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/brand_probe.rs"));
}
struct TestPlatform(Rc<MinimalSoftwareWindow>);
impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}
#[test]
fn brand_textures_are_lossless_in_both_themes_and_scaled_views() {
    let capture = std::env::var_os("NJORUN_CAPTURE_BRAND_REFERENCE").is_some();
    let source = include_str!(concat!(env!("OUT_DIR"), "/brand_probe.rs"))
        .split_whitespace()
        .collect::<String>();
    let caches = source.matches("LazyLock<sp::StaticTextures>").count();
    if capture {
        assert_eq!(std::env::var("NJORUN_BRAND_RAW").as_deref(), Ok("1"));
        assert_eq!(
            caches, 0,
            "references must use original uncompressed textures"
        );
    } else {
        assert_eq!(
            caches, 3,
            "all three original brand assets must be compressed and cached"
        );
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = generated::BrandProbe::new().unwrap();
    ui.show().unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = root.join("../../target/brand-review/current");
    std::fs::create_dir_all(&output).unwrap();
    for light in [false, true] {
        for scale in [1_u32, 2] {
            let (width, height) = (1080 * scale, 600 * scale);
            ui.set_light(light);
            window.set_size(PhysicalSize::new(width, height));
            assert_eq!(window.size(), PhysicalSize::new(width, height));
            window.request_redraw();
            let mut pixels = vec![Rgb8Pixel::default(); (width * height) as usize];
            assert!(window.draw_if_needed(|r| {
                r.render(&mut pixels, width as usize);
            }));
            let bytes: Vec<u8> = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
            let name = format!(
                "brand-{}-{scale}x.png",
                if light { "light" } else { "dark" }
            );
            let mut encoder = png::Encoder::new(
                std::fs::File::create(output.join(&name)).unwrap(),
                width,
                height,
            );
            encoder.set_color(png::ColorType::Rgb);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&bytes)
                .unwrap();
            let reference = root.join("tests/fixtures").join(&name);
            if capture {
                std::fs::copy(output.join(&name), reference).unwrap();
            } else {
                let decoder = png::Decoder::new(std::io::BufReader::new(
                    std::fs::File::open(reference).unwrap(),
                ));
                let mut reader = decoder.read_info().unwrap();
                let mut expected = vec![0; reader.output_buffer_size().unwrap()];
                let info = reader.next_frame(&mut expected).unwrap();
                expected.truncate(info.buffer_size());
                assert_eq!(
                    bytes.len(),
                    expected.len(),
                    "frame dimensions changed in {name}"
                );
                let first_difference = bytes
                    .iter()
                    .zip(&expected)
                    .position(|(actual, expected)| actual != expected);
                assert_eq!(first_difference, None, "brand pixels changed in {name}");
            }
        }
    }
}
