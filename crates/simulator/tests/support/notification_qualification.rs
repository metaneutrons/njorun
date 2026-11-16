//! Real software-rendered notification fixtures and UI/transport admission checks.

use std::cell::RefCell;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, atomic::AtomicBool, mpsc};
use std::time::{SystemTime, UNIX_EPOCH};

use njorun_app_core::notifications::{Notice, NotificationOperation, Origin, Severity};
use njorun_app_core::{
    ConnectionStatus, Dashboard, EntityDomain, EntityTile, HaEntityState, Room, RoomId,
};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, Model, PhysicalSize, Rgb8Pixel};

use super::super::{
    apply_runtime_event, install_callbacks, render, retry_settings_acknowledgements,
};
use super::{MainWindow, ViewState};
use crate::{RuntimeCommand, RuntimeEvent};

struct TestPlatform(Rc<MinimalSoftwareWindow>);
impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

fn notice(id: &str, severity: Severity) -> Notice {
    Notice { id: id.into(), title: "Wasser im Hauswirtschaftsraum erkannt".into(),
        message: "Der Sensor neben der Waschmaschine meldet Wasser. Bitte prüfe den Raum.\nGelesen setzt den Sensor nicht zurück.".into(),
        severity, timeout_s: 0 }
}

fn send(
    ui: &MainWindow,
    state: &Rc<RefCell<ViewState>>,
    id: &str,
    operation: NotificationOperation,
) {
    let expires_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 10;
    apply_runtime_event(
        ui,
        state,
        PhysicalSize::new(960, 600),
        RuntimeEvent::Notification(crate::NotificationDelivery {
            command_id: id.into(),
            operation,
            expires_at,
            session_generation: 1,
            active: Arc::new(AtomicBool::new(true)),
        }),
    );
}

fn frame(ui: &MainWindow, window: &MinimalSoftwareWindow, name: &str) -> Vec<Rgb8Pixel> {
    let size = window.size();
    let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
    ui.window().request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, size.width as usize);
    }));
    let directory =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/notification-review");
    fs::create_dir_all(&directory).unwrap();
    let mut encoder = png::Encoder::new(
        BufWriter::new(File::create(directory.join(format!("{name}.png"))).unwrap()),
        size.width,
        size.height,
    );
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let bytes: Vec<_> = pixels
        .iter()
        .flat_map(|pixel| [pixel.r, pixel.g, pixel.b])
        .collect();
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&bytes)
        .unwrap();
    pixels
}

fn tap(ui: &MainWindow, x: f32, y: f32) {
    for event in [
        WindowEvent::PointerPressed {
            position: slint::LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        },
        WindowEvent::PointerReleased {
            position: slint::LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        },
    ] {
        ui.window().dispatch_event(event);
        slint::platform::update_timers_and_animations();
    }
}

fn state() -> ViewState {
    let mut state = ViewState::new();
    state.settings.settings.language = "de".into();
    state.settings.settings.home_view = "rooms".into();
    state.settings.settings.theme = "light".into();
    state.settings.settings.brightness = 100;
    state.update_display();
    state.clock_label = "09:41".into();
    let entities = (0..9)
        .map(|index| {
            let id = format!("light.lamp_{index}");
            EntityTile {
                entity_id: id.clone(),
                name: ["Deckenleuchte", "Stehlampe", "Leselicht"][index % 3].into(),
                icon: None,
                domain: EntityDomain::Light,
                state: Some(HaEntityState {
                    entity_id: id,
                    state: "off".into(),
                    attributes: std::collections::BTreeMap::default(),
                    last_updated: None,
                    last_changed: None,
                }),
                is_stale: false,
                command_enabled: true,
                action_feedback: None,
            }
        })
        .collect();
    let room = Room {
        id: RoomId::Area("living".into()),
        name: "Wohnzimmer".into(),
        entities,
    };
    state.selected_room = Some(room.id.clone());
    state.dashboard = Some(Dashboard {
        connection: ConnectionStatus::Ready,
        is_stale: false,
        rooms: vec![room],
    });
    state
}

#[test]
#[allow(clippy::too_many_lines)] // Keep the real-window interaction sequence on one UI thread.
fn notifications_preserve_layout_and_confirm_admission() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = MainWindow::new().unwrap();
    ui.show().unwrap();
    ui.window().set_size(PhysicalSize::new(960, 600));
    ui.set_network_link("ethernet".into());
    let state = Rc::new(RefCell::new(state()));
    let (tx, rx) = mpsc::sync_channel(32);
    install_callbacks(&ui, &state, tx.clone());
    render(&ui, &state.borrow());
    let baseline = frame(&ui, &window, "landscape-baseline");
    tap(&ui, 856.0, 452.0);
    assert!(matches!(rx.try_recv(), Ok(RuntimeCommand::Tap(id)) if id == "light.lamp_2"));
    // Force an off display, then prove an incoming alarm wakes it.
    state.borrow_mut().display_controller.turn_off();
    state.borrow_mut().update_display();
    send(
        &ui,
        &state,
        "cmd1",
        NotificationOperation::Notify(notice("water", Severity::Alarm)),
    );
    assert!(!ui.get_display_off());
    assert!(ui.get_has_notice_preview());
    retry_settings_acknowledgements(&tx, &state);
    assert!(matches!(
        rx.try_recv(),
        Ok(RuntimeCommand::NotificationResult(receipt)) if receipt.accepted
    ));
    frame(&ui, &window, "landscape-alarm-banner");
    // Header action opens the scrollable center, and the real close target dismisses it.
    tap(&ui, 723.0, 30.0);
    assert!(ui.get_notice_panel_open());
    frame(&ui, &window, "landscape-alarm-center");
    tap(&ui, 888.0, 44.0);
    assert!(!ui.get_notice_panel_open());
    ui.invoke_read_notice("ha".into(), "water".into());
    assert!(!ui.get_has_notice_preview());
    assert_eq!(ui.get_notices().row_count(), 1);
    let read = frame(&ui, &window, "landscape-alarm-read");
    // Reading keeps the source alarm and restores exactly the original card pixels.
    for y in 124..576 {
        for x in 285..936 {
            assert_eq!(
                baseline[y * 960 + x],
                read[y * 960 + x],
                "card position/content changed"
            );
        }
    }
    tap(&ui, 856.0, 452.0);
    assert!(matches!(rx.try_recv(), Ok(RuntimeCommand::Tap(id)) if id == "light.lamp_2"));
    // The same source update must not reopen an already-read alarm.
    send(
        &ui,
        &state,
        "cmd2",
        NotificationOperation::Notify(notice("water", Severity::Alarm)),
    );
    assert!(!ui.get_has_notice_preview());
    // Long titles/bodies remain available in the center under scaling and both orientations.
    let mut long = notice("long", Severity::Warning);
    long.title =
        "Hinweis zum Heizungs- und Lüftungsbetrieb im Wohnzimmer mit offenem Essbereich".into();
    long.message =
        "Bitte die Fenster schließen und anschließend die Temperatur prüfen. ".repeat(12);
    send(&ui, &state, "cmd3", NotificationOperation::Notify(long));
    for (width, height, scale, label) in [
        (960, 600, 1.0, "landscape"),
        (800, 1280, 1.0, "portrait"),
        (800, 1280, 2.0, "portrait-200"),
        (1280, 800, 1.5, "landscape-150"),
    ] {
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        ui.window().set_size(PhysicalSize::new(width, height));
        for dark in [false, true] {
            state.borrow_mut().settings.settings.theme = if dark { "dark" } else { "light" }.into();
            render(&ui, &state.borrow());
            ui.set_notice_panel_open(true);
            frame(
                &ui,
                &window,
                &format!(
                    "{label}-{}-long-message",
                    if dark { "dark" } else { "light" }
                ),
            );
            if label == "portrait-200" && !dark {
                let before = frame(&ui, &window, "portrait-200-before-scroll");
                ui.window().dispatch_event(WindowEvent::PointerScrolled {
                    position: slint::LogicalPosition::new(200.0, 400.0),
                    delta_x: 0.0,
                    delta_y: -700.0,
                });
                let after = frame(&ui, &window, "portrait-200-scrolled");
                assert_ne!(before, after, "the long notification body must scroll");
                tap(&ui, 328.0, 44.0);
                assert!(!ui.get_notice_panel_open());
            }
        }
    }
    // Capacity rejection is reported to HA; reading is not removal and never evicts alarms.
    state
        .borrow()
        .notifications
        .borrow_mut()
        .clear(Origin::HomeAssistant, "long");
    for i in 1..12 {
        send(
            &ui,
            &state,
            &format!("fill{i}"),
            NotificationOperation::Notify(notice(&format!("alarm{i}"), Severity::Alarm)),
        );
    }
    send(
        &ui,
        &state,
        "overflow",
        NotificationOperation::Notify(notice("overflow", Severity::Alarm)),
    );
    assert!(
        state
            .borrow()
            .pending_notification_results
            .iter()
            .any(|receipt| receipt.command_id == "overflow" && !receipt.accepted)
    );
    send(
        &ui,
        &state,
        "clear",
        NotificationOperation::Dismiss { id: "water".into() },
    );
    assert!(
        !state
            .borrow()
            .notifications
            .borrow()
            .entries()
            .iter()
            .any(|e| e.notice.id == "water")
    );
    // Local source conditions share the center and resolve without changing HA notices.
    apply_runtime_event(
        &ui,
        &state,
        PhysicalSize::new(960, 600),
        RuntimeEvent::Status("Dashboard connected; Njörun management is unavailable".into()),
    );
    assert!(
        state
            .borrow()
            .notifications
            .borrow()
            .entries()
            .iter()
            .any(|e| e.origin == Origin::System && e.notice.id == "connection")
    );
    ui.invoke_remove_notice("system".into(), "connection".into());
    assert!(
        state
            .borrow()
            .notifications
            .borrow()
            .entries()
            .iter()
            .any(|e| e.origin == Origin::System && e.notice.id == "connection")
    );
    apply_runtime_event(
        &ui,
        &state,
        PhysicalSize::new(960, 600),
        RuntimeEvent::Status("Connected".into()),
    );
    assert!(
        !state
            .borrow()
            .notifications
            .borrow()
            .entries()
            .iter()
            .any(|e| e.origin == Origin::System && e.notice.id == "connection")
    );
    apply_runtime_event(
        &ui,
        &state,
        PhysicalSize::new(960, 600),
        RuntimeEvent::EntityLimit(5),
    );
    assert!(ui.get_notices().iter().any(|n| n.id == "selection"));
    apply_runtime_event(
        &ui,
        &state,
        PhysicalSize::new(960, 600),
        RuntimeEvent::EntityLimit(0),
    );
    assert!(!ui.get_notices().iter().any(|n| n.id == "selection"));
    // Expired transport operations never reach the retained center.
    state.borrow_mut().pending_notification_results.clear();
    apply_runtime_event(
        &ui,
        &state,
        PhysicalSize::new(960, 600),
        RuntimeEvent::Notification(crate::NotificationDelivery {
            command_id: "expired".into(),
            operation: NotificationOperation::Notify(notice("expired", Severity::Alarm)),
            expires_at: 0,
            session_generation: 1,
            active: Arc::new(AtomicBool::new(true)),
        }),
    );
    assert_eq!(
        state.borrow().pending_notification_results.back(),
        Some(&crate::NotificationReceipt {
            command_id: "expired".into(),
            session_generation: 1,
            accepted: false,
            expired: true
        })
    );
    assert!(!ui.get_notices().iter().any(|n| n.id == "expired"));
    state.borrow_mut().pending_notification_results.clear();
    apply_runtime_event(
        &ui,
        &state,
        PhysicalSize::new(960, 600),
        RuntimeEvent::Notification(crate::NotificationDelivery {
            command_id: "stale".into(),
            operation: NotificationOperation::Notify(notice("stale", Severity::Alarm)),
            expires_at: u64::MAX,
            session_generation: 1,
            active: Arc::new(AtomicBool::new(false)),
        }),
    );
    assert!(!ui.get_notices().iter().any(|n| n.id == "stale"));
    assert!(state.borrow().pending_notification_results.is_empty());
}
