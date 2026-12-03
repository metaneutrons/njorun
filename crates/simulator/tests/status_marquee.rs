//! Exercise the dashboard warning with a stalled connection and a long error string.

use std::{cell::Cell, rc::Rc, time::Duration};

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
use slint::platform::{Platform, PlatformError, WindowAdapter, update_timers_and_animations};
use slint::{ComponentHandle, PhysicalSize, Rgb8Pixel};

slint::slint! {
    import { MainWindow } from "../ui/main.slint";
    export { MainWindow }
}

struct TestPlatform {
    window: Rc<MinimalSoftwareWindow>,
    time: Rc<Cell<Duration>>,
}

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.time.get()
    }
}

#[test]
fn long_warning_scrolls_inside_the_header_and_respects_reduced_motion() {
    const WIDTH: usize = 440;
    const HEIGHT: usize = 600;
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let time = Rc::new(Cell::new(Duration::ZERO));
    slint::platform::set_platform(Box::new(TestPlatform {
        window: window.clone(),
        time: time.clone(),
    }))
    .expect("set platform");
    let ui = MainWindow::new().expect("dashboard UI");
    ui.set_boot_screen(false);
    ui.set_dark_mode(true);
    ui.set_connection_ready(false);
    ui.set_connection_text(
        ("Home Assistant ist nicht erreichbar. Prüfe Verbindung und Zertifikat. ")
            .repeat(3)
            .into(),
    );
    window.set_size(PhysicalSize::new(
        WIDTH.try_into().unwrap(),
        HEIGHT.try_into().unwrap(),
    ));
    ui.show().expect("show dashboard UI");

    let frame = || {
        let mut pixels = vec![Rgb565Pixel(0); WIDTH * HEIGHT];
        window.request_redraw();
        assert!(window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, WIDTH);
        }));
        pixels
    };
    let header = || frame()[76 * WIDTH..106 * WIDTH].to_vec();
    let advance = || {
        for _ in 0..65 {
            time.set(time.get() + Duration::from_millis(45));
            update_timers_and_animations();
        }
    };
    let before = header();
    advance();
    let after = header();
    assert!(before != after, "the long warning did not scroll");

    let warning = Rgb565Pixel::from(Rgb8Pixel {
        r: 0xff,
        g: 0xdb,
        b: 0x83,
    });
    for frame in [&before, &after] {
        assert!(frame.contains(&warning), "warning text missing");
        for row in frame.as_chunks::<WIDTH>().0 {
            assert!(
                !row[..20].contains(&warning),
                "warning crossed the left inset"
            );
            assert!(
                !row[WIDTH - 20..].contains(&warning),
                "warning crossed the right inset"
            );
        }
    }
    ui.set_reduced_motion(true);
    let before = header();
    advance();
    assert!(before == header(), "warning moved with reduced motion");

    ui.set_reduced_motion(false);
    ui.set_inspect_status(true);
    // The status panel begins six pixels below the 76 px header at this size.
    let popover = || frame()[82 * WIDTH..130 * WIDTH].to_vec();
    let before = popover();
    advance();
    let after = popover();
    assert!(before != after, "the expanded warning did not scroll");
    for (first, last) in before
        .as_chunks::<WIDTH>()
        .0
        .iter()
        .zip(after.as_chunks::<WIDTH>().0)
    {
        assert_eq!(
            &first[..14],
            &last[..14],
            "text crossed the left popover inset"
        );
        assert_eq!(
            &first[WIDTH - 14..],
            &last[WIDTH - 14..],
            "text crossed the right popover inset"
        );
    }
}
