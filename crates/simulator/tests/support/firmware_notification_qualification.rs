//! Runs the actual firmware adapter on a software window, with the real session gate.
use std::fs::{self, File};
use std::io::BufWriter;
use std::rc::Rc;
use std::sync::mpsc;

use super::{Adapter, MainWindow, install};
use njorun_app_core::display::DisplayController;
use njorun_app_core::notifications::delivery::NotificationSession;
use njorun_app_core::settings::Settings;
use serde_json::{Value, json};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PlatformError, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, Model, PhysicalSize, Rgb8Pixel};

struct TestPlatform(Rc<MinimalSoftwareWindow>);
impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

fn command(command_id: &str, id: &str, severity: &str, timeout_s: u32) -> Value {
    json!({"type":"command", "command_id":command_id, "name":"notify", "expires_at":110,
        "value":{"id":id, "title":"Wasser im Hauswirtschaftsraum erkannt",
        "message":"Der Sensor neben der Waschmaschine meldet Wasser. Bitte prüfe den Raum.",
        "severity":severity,"timeout_s":timeout_s}})
}

fn frame(ui: &MainWindow, window: &MinimalSoftwareWindow, name: &str) {
    let size = window.size();
    let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
    ui.window().request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, size.width as usize);
    }));
    let directory = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/firmware-notification-review");
    fs::create_dir_all(&directory).unwrap();
    let mut encoder = png::Encoder::new(
        BufWriter::new(File::create(directory.join(format!("{name}.png"))).unwrap()),
        size.width,
        size.height,
    );
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let bytes: Vec<_> = pixels.into_iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&bytes)
        .unwrap();
}

#[test]
#[allow(clippy::too_many_lines)] // One thread owns the firmware-style UI lifecycle and callbacks.
fn firmware_adapter_delivers_reads_expires_and_wakes_without_replaying() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = MainWindow::new().unwrap();
    ui.show().unwrap();
    ui.window().set_size(PhysicalSize::new(800, 1280));
    ui.set_boot_screen(false);
    ui.set_connection_ready(true);
    ui.set_connection_text("Home Assistant verbunden".into());
    ui.set_clock_time("09:41".into());
    ui.set_german(true);
    let (tx, rx) = mpsc::channel();
    install(&ui, move |action| tx.send(action).unwrap());
    let mut adapter = Adapter::default();
    let mut session = NotificationSession::new();
    let mut display = DisplayController::new(0);
    let settings = Settings {
        brightness: 70,
        ..Settings::default()
    };
    display.turn_off();
    let info = session
        .accept(
            &command("info1", "info", "info", 1),
            100,
            &["notifications"],
        )
        .unwrap();
    let receipt = adapter.receive(info, 100, 0, &mut display).unwrap();
    assert_eq!(session.take_result(&receipt, 100).unwrap()["ok"], true);
    assert!(
        display.state(0, &settings).is_off,
        "ordinary notices do not wake the panel"
    );
    assert!(!adapter.expire(999));
    assert!(adapter.expire(1000));
    adapter.render(&ui, true, 0, 1000);
    assert_eq!(ui.get_notices().row_count(), 0);

    let alarm = session
        .accept(
            &command("alarm1", "water", "alarm", 0),
            100,
            &["notifications"],
        )
        .unwrap();
    let receipt = adapter.receive(alarm, 100, 1000, &mut display).unwrap();
    assert_eq!(session.take_result(&receipt, 100).unwrap()["ok"], true);
    assert!(!display.state(1000, &settings).is_off);
    assert_eq!(display.state(1000, &settings).brightness, 70);
    adapter.render(&ui, true, 0, 1000);
    assert!(ui.get_notifications_managed());
    assert_eq!(ui.get_notice_preview().id, "water");
    for (width, height, scale, name) in [
        (800, 1280, 1.0, "portrait"),
        (1280, 800, 1.0, "landscape"),
        (800, 1280, 2.0, "portrait-200"),
    ] {
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        ui.window().set_size(PhysicalSize::new(width, height));
        for dark in [false, true] {
            ui.set_dark_mode(dark);
            ui.set_notice_panel_open(false);
            frame(
                &ui,
                &window,
                &format!(
                    "{name}-{}-announcement",
                    if dark { "dark" } else { "light" }
                ),
            );
            ui.set_notice_panel_open(true);
            frame(
                &ui,
                &window,
                &format!("{name}-{}-center", if dark { "dark" } else { "light" }),
            );
        }
    }
    let mut audio_profiles = njorun_app_core::notifications::audio::AudioProfiles::default();
    audio_profiles.alarm.mode = njorun_app_core::notifications::audio::AudioMode::IntervalUntilRead;
    audio_profiles.alarm.interval_s = 7;
    assert!(matches!(
        adapter.audio_tick(&audio_profiles, 1000, false),
        njorun_app_core::notifications::audio::AudioAction::Play { .. }
    ));
    ui.invoke_read_notice("ha".into(), "water".into());
    adapter.action(rx.try_recv().unwrap());
    adapter.render(&ui, true, 0, 1000);
    assert_eq!(
        adapter.audio_tick(&audio_profiles, 1001, true),
        njorun_app_core::notifications::audio::AudioAction::Stop
    );
    assert!(!ui.get_has_notice_preview());
    assert_eq!(
        ui.get_notices().row_count(),
        1,
        "reading must retain the source alarm"
    );
    display.turn_off();
    let repeat = session
        .accept(
            &command("repeat", "water", "alarm", 0),
            100,
            &["notifications"],
        )
        .unwrap();
    let receipt = adapter.receive(repeat, 100, 2000, &mut display).unwrap();
    assert!(receipt.accepted);
    assert!(
        display.state(2000, &settings).is_off,
        "an identical read alarm must not wake again"
    );
    session.take_result(&receipt, 100).unwrap();

    // The firmware callbacks cannot remove condition-based local warnings.
    ui.set_connection_ready(false);
    adapter.render(&ui, true, 5, 2000);
    ui.invoke_remove_notice("system".into(), "connection".into());
    adapter.action(rx.try_recv().unwrap());
    adapter.render(&ui, true, 5, 2000);
    assert!(ui.get_notices().iter().any(|item| item.id == "connection"));
    ui.set_connection_ready(true);
    adapter.render(&ui, true, 0, 2000);
    assert_eq!(ui.get_notices().row_count(), 1);
    adapter.action_error("Service fehlgeschlagen", true, 2000);
    adapter.render(&ui, true, 0, 2000);
    ui.invoke_read_notice("system".into(), "action".into());
    adapter.action(rx.try_recv().unwrap());
    ui.invoke_remove_notice("system".into(), "action".into());
    adapter.action(rx.try_recv().unwrap());
    adapter.render(&ui, true, 0, 2000);
    assert_eq!(ui.get_notices().row_count(), 1);

    for i in 0..11 {
        let delivery = session
            .accept(
                &command(&format!("fill{i}"), &format!("alarm{i}"), "alarm", 0),
                100,
                &["notifications"],
            )
            .unwrap();
        let receipt = adapter.receive(delivery, 100, 2000, &mut display).unwrap();
        assert!(receipt.accepted);
        session.take_result(&receipt, 100).unwrap();
    }
    let full = session
        .accept(
            &command("overflow", "overflow", "alarm", 0),
            100,
            &["notifications"],
        )
        .unwrap();
    let receipt = adapter.receive(full, 100, 2000, &mut display).unwrap();
    assert_eq!(
        session.take_result(&receipt, 100).unwrap()["reason"],
        "failed"
    );
    adapter.render(&ui, true, 0, 2000);
    assert_eq!(ui.get_notices().row_count(), 12);
    assert!(ui.get_notices().iter().any(|item| item.id == "water"));

    let dismissal = json!({"type":"command","command_id":"clear","name":"dismiss_notification","expires_at":110,"value":{"id":"water"}});
    let delivery = session.accept(&dismissal, 100, &["notifications"]).unwrap();
    let receipt = adapter.receive(delivery, 100, 2000, &mut display).unwrap();
    assert!(receipt.accepted);
    session.take_result(&receipt, 100).unwrap();
    adapter.render(&ui, true, 0, 2000);
    assert!(!ui.get_notices().iter().any(|item| item.id == "water"));

    let expired = session
        .accept(
            &command("expired", "expired", "alarm", 0),
            100,
            &["notifications"],
        )
        .unwrap();
    let receipt = adapter.receive(expired, 110, 3000, &mut display).unwrap();
    assert_eq!(
        session.take_result(&receipt, 110).unwrap()["reason"],
        "expired"
    );
    let stale = session
        .accept(
            &command("stale", "stale", "alarm", 0),
            100,
            &["notifications"],
        )
        .unwrap();
    drop(session);
    assert!(adapter.receive(stale, 100, 3000, &mut display).is_none());
    adapter.render(&ui, true, 0, 3000);
    assert!(
        !ui.get_notices()
            .iter()
            .any(|item| item.id == "expired" || item.id == "stale")
    );
}
