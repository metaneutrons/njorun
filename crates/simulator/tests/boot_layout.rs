//! The tablet's RGB565 renderer must keep the boot identity fixed across connection stages.

use std::rc::Rc;

use njorun_app_core::orientation::Orientation;
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, RenderingRotation, RepaintBufferType, Rgb565Pixel,
};
use slint::platform::{Platform, PlatformError, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize, Rgb8Pixel};

slint::slint! {
    import { CommissioningWindow } from "../ui/main.slint";
    export { CommissioningWindow }
}

struct TestPlatform(Rc<MinimalSoftwareWindow>);

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

#[test]
fn first_frame_and_connection_states_keep_the_same_identity_in_all_orientations() {
    const WIDTH: u32 = 800;
    const HEIGHT: u32 = 1280;
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).expect("set platform");
    let ui = CommissioningWindow::new().expect("commissioning UI");
    ui.set_oobe(false);
    ui.set_german(true);
    ui.set_reduced_motion(true);
    ui.set_selected_wifi("Test WLAN".into());
    ui.set_selected_instance("homeassistant.local:8123".into());
    ui.set_stage("boot".into());

    for orientation in Orientation::ALL {
        let (width, height) = orientation.logical_size(WIDTH, HEIGHT);
        ui.set_viewport_width(i32::try_from(width).expect("logical width"));
        ui.set_viewport_height(i32::try_from(height).expect("logical height"));
        ui.set_landscape(orientation.is_landscape());
        window.set_size(PhysicalSize::new(width, height));
        ui.show().expect("show commissioning UI");
        let rotation = match orientation.rotation_degrees() {
            90 => RenderingRotation::Rotate90,
            180 => RenderingRotation::Rotate180,
            270 => RenderingRotation::Rotate270,
            _ => RenderingRotation::NoRotation,
        };
        let snapshot = |stage: &str, error: &str| {
            ui.set_stage(stage.into());
            ui.set_error_message(error.into());
            auditable_regions(&window, orientation, rotation, WIDTH, HEIGHT, height)
        };
        let first = snapshot("boot", "");
        let logo_color = Rgb565Pixel::from(Rgb8Pixel {
            r: 0x14,
            g: 0x2d,
            b: 0x3a,
        });
        assert!(
            first.contains(&logo_color),
            "{orientation:?}: boot logo missing"
        );
        for (stage, error) in [
            ("connecting", ""),
            ("loading", ""),
            ("loading", "Home Assistant antwortet nicht. Neuer Versuch …"),
        ] {
            assert!(
                first == snapshot(stage, error),
                "{orientation:?} {stage} {error}: brand or footer moved"
            );
        }
        ui.hide().expect("hide commissioning UI");
        ui.set_stage("boot".into());
    }
}

fn auditable_regions(
    window: &MinimalSoftwareWindow,
    orientation: Orientation,
    rotation: RenderingRotation,
    width: u32,
    height: u32,
    logical_height: u32,
) -> Vec<Rgb565Pixel> {
    let mut frame = vec![Rgb565Pixel(0); (width * height) as usize];
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        renderer.set_rendering_rotation(rotation);
        renderer.render(&mut frame, width as usize);
    }));
    frame
        .into_iter()
        .zip(0..width * height)
        .filter_map(|(pixel, index)| {
            let (_, y) = orientation.to_logical(index % width, index / width, width, height);
            (y < logical_height / 2 || y >= logical_height - 64).then_some(pixel)
        })
        .collect()
}
