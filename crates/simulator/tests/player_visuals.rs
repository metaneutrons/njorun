//! Native screenshot qualification for the media player and its library states.
#![recursion_limit = "256"]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::path::Path;
use std::rc::Rc;

use njorun_app_core::controls;
use njorun_app_core::{
    ActionFeedback, ActionKind, ConnectionStatus, Dashboard, DetailAction, EntityDomain,
    EntityTile, HaEntityState, PlaybackTarget, Room, RoomId,
};
use serde_json::{Value, json};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
use slint::platform::{Platform, PlatformError, WindowAdapter};
use slint::{
    ComponentHandle, Image, Model, ModelRc, PhysicalSize, Rgb8Pixel, SharedPixelBuffer,
    SharedString, VecModel,
};

slint::slint! {
    import {
        MainWindow,
        DetailsItem,
        EntityIcon,
        ControlItem,
        InputItem,
        ResultItem,
        PlayerData,
    } from "../ui/main.slint";
    export {
        MainWindow,
        DetailsItem,
        EntityIcon,
        ControlItem,
        InputItem,
        ResultItem,
        PlayerData,
    }
}

#[path = "../src/control_adapter.rs"]
#[allow(dead_code)] // The native preview does not need to drive dashboard media-group choices.
mod control_adapter;

const ALL_FEATURES: u64 = (1 << 23) - 1;
const PALETTES: [&str; 5] = ["njorun", "graphite", "warm", "orange", "porcelain"];
const SIZES: [(&str, u32, u32); 2] = [("portrait", 800, 1280), ("landscape", 1280, 800)];

struct TestPlatform {
    windows: RefCell<VecDeque<Rc<MinimalSoftwareWindow>>>,
}

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window: Rc<dyn WindowAdapter> =
            self.windows.borrow_mut().pop_front().ok_or_else(|| {
                PlatformError::Other("no software test window remains".to_owned())
            })?;
        Ok(window)
    }
}

fn player(state_name: &str) -> EntityTile {
    let entity_id = "media_player.studio".to_owned();
    let attributes = json!({
        "supported_features": ALL_FEATURES,
        "media_title": "Blue Train",
        "media_artist": "John Coltrane",
        "media_album_name": "Blue Train",
        "source": "Local library",
        "source_list": ["Local library", "Radio"],
        "sound_mode": "studio",
        "sound_mode_list": ["studio", "movie"],
        "media_position": 75,
        "media_duration": 240,
        "volume_level": 0.42,
        "is_volume_muted": true,
        "shuffle": false,
        "repeat": "all",
    });
    let mut attributes = attributes
        .as_object()
        .expect("fixture attributes are an object")
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<BTreeMap<_, _>>();
    if state_name == "off" {
        for key in [
            "media_title",
            "media_artist",
            "media_album_name",
            "media_position",
            "media_duration",
        ] {
            attributes.remove(key);
        }
    }
    EntityTile {
        entity_id: entity_id.clone(),
        name: "Studio speakers".to_owned(),
        icon: None,
        domain: EntityDomain::MediaPlayer,
        state: Some(HaEntityState {
            entity_id,
            state: state_name.to_owned(),
            attributes,
            last_updated: Some("2026-11-14T10:00:00Z".to_owned()),
            last_changed: Some("2026-11-14T09:58:00Z".to_owned()),
        }),
        is_stale: false,
        command_enabled: true,
        action_feedback: None,
    }
}

fn details(tile: &EntityTile) -> DetailsItem {
    DetailsItem {
        entity_id: tile.entity_id.clone().into(),
        name: tile.name.clone().into(),
        value: tile
            .state
            .as_ref()
            .map_or("unknown", |state| state.state.as_str())
            .into(),
        update_time: "14.11.2026 · 10:00".into(),
        timestamp_label: "Last changed".into(),
        reason: "".into(),
        attributes: "".into(),
        icon: EntityIcon::MediaPlayer,
        unavailable: !tile.is_available(),
        can_toggle: false,
        controls_enabled: tile.command_enabled && !tile.is_stale && tile.is_available(),
        intercom_available: false,
        intercom_active: false,
        intercom_pending: false,
        control: "media".into(),
        slider_action: "".into(),
        slider_min: 0.0,
        slider_max: 100.0,
        slider_step: 1.0,
        slider_value: 0.0,
        slider_unit: "".into(),
        options: ModelRc::default(),
        selected_option: "".into(),
        locked: false,
        playing: tile
            .state
            .as_ref()
            .is_some_and(|state| state.state == "playing"),
        has_volume: false,
        needs_code: false,
        actions: ModelRc::default(),
        camera_image: Image::default(),
        camera_loading: false,
    }
}

fn group_dashboard(selected: &EntityTile) -> Dashboard {
    let peer = |id: &str, name: &str| {
        let attributes = BTreeMap::from([("supported_features".to_owned(), json!(524_288))]);
        EntityTile {
            entity_id: id.to_owned(),
            name: name.to_owned(),
            icon: None,
            domain: EntityDomain::MediaPlayer,
            state: Some(HaEntityState {
                entity_id: id.to_owned(),
                state: "idle".to_owned(),
                attributes,
                last_updated: None,
                last_changed: None,
            }),
            is_stale: false,
            command_enabled: true,
            action_feedback: None,
        }
    };
    Dashboard {
        connection: ConnectionStatus::Ready,
        is_stale: false,
        rooms: vec![Room {
            id: RoomId::Area("music-room".to_owned()),
            name: "Music room".to_owned(),
            entities: vec![
                selected.clone(),
                peer("media_player.kitchen", "Kitchen"),
                peer("media_player.office", "Office"),
            ],
        }],
    }
}

#[allow(clippy::cast_possible_truncation)]
fn abstract_cover() -> Image {
    let width = 96_u32;
    let height = 96_u32;
    let mut pixels = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
    let data = pixels.make_mut_bytes();
    for y in 0..height {
        for x in 0..width {
            let offset = usize::try_from((y * width + x) * 3).expect("pixel offset fits usize");
            let band = (x / 16 + y / 16) % 2 == 0;
            data[offset] = if band { 24 + (x * 2) as u8 } else { 205 };
            data[offset + 1] = if band { 96 + y as u8 } else { 38 };
            data[offset + 2] = if band { 178 } else { 96 + (x + y) as u8 / 2 };
        }
    }
    Image::from_rgb8(pixels)
}

fn install_player(ui: &MainWindow, tile: &EntityTile, artwork: &Image) {
    ui.set_details_data(details(tile));
    ui.set_details_open(true);
    ui.set_details_fullscreen(true);
    ui.set_image_status("".into());
    ui.set_entity_image(artwork.clone());
    ui.set_media_section("player".into());
    ui.set_media_query_busy(false);
    ui.set_media_query_title("".into());
    ui.set_media_browse_path(ModelRc::default());
    ui.set_media_browse_titles(ModelRc::default());
    ui.set_media_groups(ModelRc::default());
    ui.set_media_page(0);
    ui.set_entity_results(ModelRc::default());
    ui.set_entity_result_message("".into());
    ui.set_entity_error("".into());
    ui.set_showing_results(false);
    ui.set_editing_controls(false);
    control_adapter::render(ui, Some(tile), false);
}

fn render(
    ui: &MainWindow,
    window: &MinimalSoftwareWindow,
    width: u32,
    height: u32,
) -> Vec<Rgb565Pixel> {
    window.set_size(PhysicalSize::new(width, height));
    window.request_redraw();
    let mut pixels = vec![Rgb565Pixel(0); (width * height) as usize];
    let drawn = window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, width as usize);
    });
    assert!(drawn, "Slint did not draw {width}x{height}");
    ui.window().request_redraw();
    pixels
}

fn save_png(path: &Path, pixels: &[Rgb565Pixel], width: u32, height: u32) {
    let mut rgb = Vec::with_capacity(pixels.len() * 3);
    for pixel in pixels {
        let value = pixel.0;
        let red = u32::from((value >> 11) & 0x1f) * 255 / 31;
        let green = u32::from((value >> 5) & 0x3f) * 255 / 63;
        let blue = u32::from(value & 0x1f) * 255 / 31;
        rgb.extend_from_slice(&[
            u8::try_from(red).expect("red channel is 8-bit"),
            u8::try_from(green).expect("green channel is 8-bit"),
            u8::try_from(blue).expect("blue channel is 8-bit"),
        ]);
    }
    let file = File::create(path).expect("create player review PNG");
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder
        .write_header()
        .expect("write PNG header")
        .write_image_data(&rgb)
        .expect("write PNG pixels");
}

fn click_at(ui: &MainWindow, x: f32, y: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(x, y);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    slint::platform::update_timers_and_animations();
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    slint::platform::update_timers_and_animations();
}

fn visual_scenarios() -> Vec<(&'static str, EntityTile, bool)> {
    let mut scenarios = [
        ("playing", "playing"),
        ("paused", "paused"),
        ("buffering", "buffering"),
        ("idle", "idle"),
        ("off", "off"),
        ("unknown-state", "unknown"),
        ("unavailable", "unavailable"),
    ]
    .into_iter()
    .map(|(name, state)| (name, player(state), true))
    .collect::<Vec<_>>();

    let mut stale = player("playing");
    stale.is_stale = true;
    scenarios.push(("stale", stale, true));

    let mut disabled = player("playing");
    disabled.command_enabled = false;
    scenarios.push(("command-disabled", disabled, true));

    scenarios.push(("no-artwork", player("playing"), false));

    let mut unknown_metadata = player("playing");
    if let Some(state) = &mut unknown_metadata.state {
        for key in [
            "media_title",
            "media_artist",
            "media_album_name",
            "media_position",
            "media_duration",
            "media_position_updated_at",
        ] {
            state.attributes.remove(key);
        }
    }
    scenarios.push(("unknown-metadata", unknown_metadata, true));

    let mut pending = player("playing");
    pending.action_feedback = Some(ActionFeedback::AwaitingAcknowledgement {
        action: ActionKind::Playback(PlaybackTarget::Paused),
    });
    scenarios.push(("pending", pending, true));

    let mut rejected = player("playing");
    rejected.action_feedback = Some(ActionFeedback::Rejected {
        reason: "The player is busy".to_owned(),
    });
    scenarios.push(("rejected", rejected, true));

    let mut unconfirmed = player("playing");
    unconfirmed.action_feedback = Some(ActionFeedback::Unconfirmed {
        action: ActionKind::Playback(PlaybackTarget::Paused),
    });
    scenarios.push(("unconfirmed", unconfirmed, true));

    let mut long_metadata = player("playing");
    if let Some(state) = &mut long_metadata.state {
        state.attributes.insert(
            "media_title".to_owned(),
            Value::String("A very long studio recording · ".repeat(24)),
        );
        state.attributes.insert(
            "media_artist".to_owned(),
            Value::String("The North Atlantic Jazz Ensemble · ".repeat(18)),
        );
        state.attributes.insert(
            "media_album_name".to_owned(),
            Value::String("Live from the renovated Hannover studio · ".repeat(14)),
        );
    }
    scenarios.push(("long-metadata", long_metadata, true));
    scenarios
}

fn render_library_case(ui: &MainWindow, name: &str) {
    ui.set_media_section("library".into());
    ui.set_media_query_title("".into());
    ui.set_media_query_busy(false);
    ui.set_media_browse_path(ModelRc::new(VecModel::from(vec![
        SharedString::from("{}"),
        SharedString::from(r#"{"media_content_type":"music","media_content_id":"albums"}"#),
    ])));
    ui.set_media_browse_titles(ModelRc::new(VecModel::from(vec![
        SharedString::from("Music library"),
        SharedString::from("Albums"),
    ])));
    ui.set_entity_results(ModelRc::default());
    ui.set_entity_result_message("".into());
    ui.set_entity_error("".into());

    match name {
        "library-loading" => {
            ui.set_media_query_title("Albums".into());
            ui.set_media_query_busy(true);
        }
        "library-results" => {
            ui.set_media_query_title("Albums".into());
            ui.set_media_query_busy(true);
            let generation = ui.get_media_query_generation();
            let children = (1..=8)
                .map(|index| {
                    let album = index == 1 || index == 4;
                    json!({
                        "media_content_id": format!("album/{index}"),
                        "media_content_type": if album { "album" } else { "track" },
                        "title": if album { format!("Blue Train {index}") } else { format!("Locomotion {index}") },
                        "can_expand": album,
                        "can_play": true,
                        "thumbnail": format!("fixture://cover/{index}"),
                    })
                })
                .collect::<Vec<_>>();
            control_adapter::media_query_response(
                ui,
                "media_player.studio",
                generation,
                &json!({"response":{"title":"Albums","children":children}}),
            );
        }
        "library-empty" => {
            ui.set_media_query_busy(true);
            let generation = ui.get_media_query_generation();
            control_adapter::media_query_response(
                ui,
                "media_player.studio",
                generation,
                &json!({"response":[]}),
            );
        }
        "library-error" => {
            ui.set_media_query_busy(true);
            control_adapter::media_query_error(
                ui,
                "media_player.studio",
                ui.get_media_query_generation(),
                "Home Assistant media browse failed",
            );
        }
        _ => panic!("unrecognized library fixture {name}"),
    }
}

fn render_secondary_section(
    ui: &MainWindow,
    section: &str,
    tile: &EntityTile,
    dashboard: &Dashboard,
) {
    ui.set_media_section(section.into());
    if section == "group" {
        control_adapter::render_media_groups(ui, Some(dashboard), Some(tile));
    }
}

fn pointer_interactions(ui: &MainWindow, window: &MinimalSoftwareWindow, artwork: &Image) {
    let media = player("playing");
    install_player(ui, &media, artwork);
    let emitted = Rc::new(RefCell::new(Vec::<(String, String, Value)>::new()));
    let emitted_by_callback = Rc::clone(&emitted);
    let media_for_callback = media;
    ui.on_detail_action(move |entity_id, ui_key, raw_argument| {
        assert_eq!(entity_id.as_str(), media_for_callback.entity_id);
        let mapped =
            control_adapter::action(&media_for_callback, ui_key.as_str(), raw_argument.as_str())
                .expect("Slint control maps to a supported detail action");
        let DetailAction::Entity { key, argument } = mapped else {
            panic!("media controls must emit entity actions");
        };
        let (_, call) = controls::plan(&media_for_callback, &key, &argument)
            .expect("emitted action is valid for the fixture capability");
        emitted_by_callback
            .borrow_mut()
            .push((key, call.service.to_owned(), argument));
    });

    let _ = render(ui, window, 800, 1280);
    click_at(ui, 400.0, 1052.0); // Primary pause button.
    click_at(ui, 108.0, 1150.0); // Mute toggle.
    click_at(ui, 400.0, 1150.0); // Volume slider, 50 percent.
    click_at(ui, 400.0, 946.0); // Seek slider, midpoint of the known duration.
    let emitted = emitted.borrow();
    assert_eq!(emitted.len(), 4, "all four pointer actions should emit");
    assert_eq!(emitted[0].0, "media_pause");
    assert_eq!(emitted[0].1, "media_pause");
    assert_eq!(emitted[1].0, "media_mute");
    assert_eq!(emitted[1].1, "volume_mute");
    assert_eq!(emitted[1].2, json!(false));
    assert_eq!(emitted[2].0, "media_volume");
    assert_eq!(emitted[2].1, "volume_set");
    assert_eq!(emitted[2].2, json!(50));
    assert_eq!(emitted[3].0, "media_seek");
    assert_eq!(emitted[3].1, "media_seek");
    assert_eq!(emitted[3].2.as_f64(), Some(120.0));
    drop(emitted);

    let navigations = Rc::new(RefCell::new(Vec::<(String, String, String)>::new()));
    let navigations_by_callback = Rc::clone(&navigations);
    ui.on_media_navigate(move |key, argument, title| {
        navigations_by_callback.borrow_mut().push((
            key.to_string(),
            argument.to_string(),
            title.to_string(),
        ));
    });
    ui.set_media_browse_path(ModelRc::new(VecModel::from(vec![
        SharedString::from("{}"),
        SharedString::from(r#"{"media_content_type":"music","media_content_id":"albums"}"#),
    ])));
    ui.set_media_browse_titles(ModelRc::new(VecModel::from(vec![
        SharedString::from("Music library"),
        SharedString::from("Albums"),
    ])));
    ui.invoke_media_navigate("library_root".into(), "{}".into(), "".into());
    ui.invoke_media_navigate("library_back".into(), "".into(), "".into());
    let navigation_events = navigations.borrow();
    assert_eq!(navigation_events.len(), 2);
    assert_eq!(
        navigation_events[0],
        ("library_root".into(), "{}".into(), String::new())
    );
    assert_eq!(navigation_events[1].0, "library_back");
    drop(navigation_events);

    // An idle player must expose real, labelled actions instead of an isolated power glyph.
    let off = player("off");
    let off_actions = Rc::new(RefCell::new(Vec::<String>::new()));
    let off_actions_by_callback = Rc::clone(&off_actions);
    let off_for_callback = off.clone();
    ui.on_detail_action(move |entity_id, ui_key, raw_argument| {
        assert_eq!(entity_id.as_str(), off_for_callback.entity_id);
        let mapped =
            control_adapter::action(&off_for_callback, ui_key.as_str(), raw_argument.as_str())
                .expect("off-player action maps to a supported detail action");
        let DetailAction::Entity { key, .. } = mapped else {
            panic!("off-player controls must emit entity actions");
        };
        off_actions_by_callback.borrow_mut().push(key);
    });
    navigations.borrow_mut().clear();
    install_player(ui, &off, artwork);
    let _ = render(ui, window, 800, 1280);
    click_at(ui, 236.0, 1034.0); // Labelled power action.
    click_at(ui, 564.0, 1034.0); // Labelled library action.
    assert_eq!(off_actions.borrow().as_slice(), ["media_power_on"]);
    assert_eq!(
        navigations.borrow().as_slice(),
        [("library_root".into(), "{}".into(), String::new())]
    );
}

fn different_pixels(first: &[Rgb565Pixel], second: &[Rgb565Pixel]) -> usize {
    first
        .iter()
        .zip(second)
        .filter(|(first, second)| first != second)
        .count()
}

fn pixel_at(pixels: &[Rgb565Pixel], width: u32, x: u32, y: u32) -> Rgb565Pixel {
    let index = usize::try_from(y * width + x).expect("pixel index fits usize");
    pixels[index]
}

fn assert_landscape_progress_rail(pixels: &[Rgb565Pixel]) {
    assert_eq!(
        pixel_at(pixels, 1280, 628, 384),
        pixel_at(pixels, 1280, 650, 384),
        "the progress fill must start at the left edge of its track"
    );
    assert_ne!(
        pixel_at(pixels, 1280, 623, 384),
        pixel_at(pixels, 1280, 628, 384),
        "the progress track must begin at x=624"
    );
    assert_ne!(
        pixel_at(pixels, 1280, 650, 384),
        pixel_at(pixels, 1280, 850, 384),
        "the known position must fill only the left part of the track"
    );
    assert_eq!(
        pixel_at(pixels, 1280, 850, 384),
        pixel_at(pixels, 1280, 1235, 384),
        "the unfilled rail must reach the right edge at x=1240"
    );
}

fn screenshot_name(
    case: &str,
    scheme: &str,
    dark: bool,
    contrast: bool,
    orientation: &str,
) -> String {
    format!(
        "{case}-{scheme}-{}-{}-{orientation}.png",
        if dark { "dark" } else { "light" },
        if contrast {
            "high-contrast"
        } else {
            "normal-contrast"
        },
    )
}

#[test]
#[allow(clippy::too_many_lines)]
fn native_media_player_screens_and_interactions_cover_states_and_palettes() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let window_075 = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let window_125 = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let window_150 = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let window_200 = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform {
        windows: RefCell::new(VecDeque::from([
            window.clone(),
            window_075.clone(),
            window_125.clone(),
            window_150.clone(),
            window_200.clone(),
        ])),
    }))
    .expect("set offscreen software renderer");
    let ui = MainWindow::new().expect("create simulator main window");
    let ui_075 = MainWindow::new().expect("create 75-percent scale window");
    let ui_125 = MainWindow::new().expect("create 125-percent scale window");
    let ui_150 = MainWindow::new().expect("create 150-percent scale window");
    let ui_200 = MainWindow::new().expect("create 200-percent scale window");
    for (scaled_ui, scale) in [
        (&ui_075, 0.75),
        (&ui_125, 1.25),
        (&ui_150, 1.5),
        (&ui_200, 2.0),
    ] {
        scaled_ui
            .window()
            .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
    }
    for current in [&ui, &ui_075, &ui_125, &ui_150, &ui_200] {
        current.set_boot_screen(false);
        current.set_connection_ready(true);
        current.set_details_open(true);
        current.set_details_fullscreen(true);
        current.set_reduced_motion(true);
        current.set_color_scheme("njorun".into());
        current.set_dark_mode(false);
        current.set_increased_contrast(false);
        current.show().expect("show simulator window");
    }

    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/player-review");
    fs::create_dir_all(&directory).expect("create player review directory");
    let cover = abstract_cover();
    let media = player("playing");

    // Every player state is rendered at both device orientations under all 16 combinations
    // of scheme, theme and contrast. The frames make the entire state matrix reviewable.
    for (case, tile, has_artwork) in visual_scenarios() {
        for scheme in PALETTES {
            for dark in [false, true] {
                for contrast in [false, true] {
                    ui.set_color_scheme(scheme.into());
                    ui.set_dark_mode(dark);
                    ui.set_increased_contrast(contrast);
                    let artwork = if has_artwork {
                        cover.clone()
                    } else {
                        Image::default()
                    };
                    install_player(&ui, &tile, &artwork);

                    let data = ui.get_player_data();
                    assert_eq!(
                        data.state.as_str(),
                        tile.state.as_ref().unwrap().state.as_str()
                    );
                    assert_eq!(
                        data.primary.key.as_str(),
                        match case {
                            "playing" | "buffering" | "no-artwork" | "unknown-metadata"
                            | "pending" | "rejected" | "unconfirmed" | "long-metadata"
                            | "stale" | "command-disabled" => {
                                "media_pause"
                            }
                            "paused" | "idle" | "unknown-state" | "unavailable" => "media_play",
                            "off" => "media_power_on",
                            _ => "",
                        },
                        "unexpected primary action in {case}"
                    );
                    let feedback_disables_controls = matches!(
                        tile.action_feedback.as_ref(),
                        Some(
                            ActionFeedback::AwaitingAcknowledgement { .. }
                                | ActionFeedback::AcceptedAwaitingState { .. }
                                | ActionFeedback::AcceptedAwaitingConfirmation { .. }
                        )
                    );
                    assert_eq!(
                        ui.get_controls_available(),
                        tile.command_enabled
                            && !tile.is_stale
                            && tile.is_available()
                            && !feedback_disables_controls,
                        "unexpected command availability in {case}"
                    );
                    if case == "unknown-metadata" {
                        assert_eq!(data.duration, 0.0);
                        assert!(!data.position_known);
                        assert!(!data.can_seek);
                        assert!(ui.get_media_title().is_empty());
                    }
                    if case == "no-artwork" {
                        assert_eq!(ui.get_entity_image().size().width, 0);
                    }

                    for (orientation, width, height) in SIZES {
                        let pixels = render(&ui, &window, width, height);
                        assert_eq!(pixels.len(), (width * height) as usize);
                        if case == "playing"
                            && scheme == "njorun"
                            && !dark
                            && !contrast
                            && orientation == "landscape"
                        {
                            assert_landscape_progress_rail(&pixels);
                        }
                        if case == "long-metadata" && orientation == "landscape" {
                            let background = pixel_at(&pixels, width, 600, 356);
                            assert!(
                                (624..1240).all(|x| pixel_at(&pixels, width, x, 356) == background),
                                "long metadata must not overflow toward the seek controls"
                            );
                        }
                        save_png(
                            &directory.join(screenshot_name(
                                case,
                                scheme,
                                dark,
                                contrast,
                                orientation,
                            )),
                            &pixels,
                            width,
                            height,
                        );
                    }
                }
            }
        }
    }

    // Library loading, results, empty and error states are independently reviewable in every
    // palette and orientation. Restore the active player before configuring each library case.
    for case in [
        "library-loading",
        "library-results",
        "library-empty",
        "library-error",
    ] {
        for scheme in PALETTES {
            for dark in [false, true] {
                for contrast in [false, true] {
                    ui.set_color_scheme(scheme.into());
                    ui.set_dark_mode(dark);
                    ui.set_increased_contrast(contrast);
                    install_player(&ui, &media, &cover);
                    render_library_case(&ui, case);
                    if case == "library-results" {
                        assert_eq!(ui.get_entity_results().row_count(), 8);
                    } else if case == "library-empty" {
                        assert_eq!(ui.get_entity_results().row_count(), 0);
                        assert_eq!(ui.get_entity_result_message().as_str(), "No results");
                    } else if case == "library-loading" {
                        assert!(ui.get_media_query_busy());
                    } else {
                        assert!(ui.get_entity_error().contains("browse failed"));
                    }
                    for (orientation, width, height) in SIZES {
                        let pixels = render(&ui, &window, width, height);
                        save_png(
                            &directory.join(screenshot_name(
                                case,
                                scheme,
                                dark,
                                contrast,
                                orientation,
                            )),
                            &pixels,
                            width,
                            height,
                        );
                    }
                }
            }
        }
    }

    // The three secondary destinations exercise their own native sections, including peer
    // group choices and the transport actions that are absent from the main player surface.
    let groups = group_dashboard(&media);
    for section in ["source", "group", "more"] {
        for scheme in PALETTES {
            for dark in [false, true] {
                for contrast in [false, true] {
                    ui.set_color_scheme(scheme.into());
                    ui.set_dark_mode(dark);
                    ui.set_increased_contrast(contrast);
                    install_player(&ui, &media, &cover);
                    render_secondary_section(&ui, section, &media, &groups);
                    match section {
                        "source" => {
                            assert!((0..ui.get_entity_controls().row_count()).any(|index| {
                                ui.get_entity_controls()
                                    .row_data(index)
                                    .is_some_and(|item| item.key == "media_source")
                            }));
                        }
                        "group" => assert_eq!(ui.get_media_groups().row_count(), 2),
                        "more" => {
                            let transport = ui.get_transport_controls();
                            assert!((0..transport.row_count()).any(|index| {
                                transport
                                    .row_data(index)
                                    .is_some_and(|item| item.key == "media_stop")
                            }));
                            assert!((0..transport.row_count()).any(|index| {
                                transport
                                    .row_data(index)
                                    .is_some_and(|item| item.key == "media_power_off")
                            }));
                        }
                        _ => unreachable!(),
                    }
                    for (orientation, width, height) in SIZES {
                        let pixels = render(&ui, &window, width, height);
                        save_png(
                            &directory.join(screenshot_name(
                                section,
                                scheme,
                                dark,
                                contrast,
                                orientation,
                            )),
                            &pixels,
                            width,
                            height,
                        );
                    }
                }
            }
        }
    }

    // Save exact 75%, 125%, 150% and 200% scaling frames at both display aspect ratios.
    for (scaled_ui, scaled_window, scale_name) in [
        (&ui_075, &window_075, "75"),
        (&ui_125, &window_125, "125"),
        (&ui_150, &window_150, "150"),
        (&ui_200, &window_200, "200"),
    ] {
        scaled_ui.set_color_scheme("njorun".into());
        scaled_ui.set_dark_mode(false);
        scaled_ui.set_increased_contrast(false);
        for case in ["playing", "library-results"] {
            install_player(scaled_ui, &media, &cover);
            if case == "library-results" {
                render_library_case(scaled_ui, case);
            }
            let scaled_case = format!("{case}-scale-{scale_name}");
            for (orientation, width, height) in SIZES {
                let pixels = render(scaled_ui, scaled_window, width, height);
                save_png(
                    &directory.join(screenshot_name(
                        &scaled_case,
                        "njorun",
                        false,
                        false,
                        orientation,
                    )),
                    &pixels,
                    width,
                    height,
                );
            }
        }
    }

    // High interface scales used to push every transport control below the first viewport.
    // Click the responsive primary button at each supported enlarged scale so this cannot regress
    // into a visually plausible but unusable player again.
    for (scaled_ui, scaled_window, scale) in [
        (&ui_125, &window_125, 1.25_f32),
        (&ui_150, &window_150, 1.5_f32),
        (&ui_200, &window_200, 2.0_f32),
    ] {
        install_player(scaled_ui, &media, &cover);
        let actions = Rc::new(RefCell::new(Vec::<String>::new()));
        let actions_by_callback = Rc::clone(&actions);
        scaled_ui.on_detail_action(move |_, key, _| {
            actions_by_callback.borrow_mut().push(key.to_string());
        });
        for (width, height) in [(800, 1280), (1280, 800)] {
            let _ = render(scaled_ui, scaled_window, width, height);
            let logical_width =
                f32::from(u16::try_from(width).expect("test width is 16-bit")) / scale;
            let logical_height =
                f32::from(u16::try_from(height).expect("test height is 16-bit")) / scale;
            let wide = logical_width > logical_height;
            let compact = if wide {
                logical_height < 700.0
            } else {
                logical_height < 1120.0 || logical_width < 640.0
            };
            let ultra_compact = if wide {
                logical_height < 480.0
            } else {
                logical_height < 700.0
            };
            let margin = if wide { 40.0 } else { 32.0 };
            let content_gap = if wide { 24.0 } else { 32.0 };
            let viewport_height = logical_height - (margin + 64.0 + content_gap) - margin - 88.0;
            let info_height = if ultra_compact && wide {
                280.0
            } else if compact {
                344.0
            } else {
                432.0
            };
            let visible_info_height = if ultra_compact {
                if wide { 144.0 } else { 208.0 }
            } else {
                info_height
            };
            let cover_gap = if compact { 16.0 } else { 24.0 };
            let cover_size = if wide {
                520.0_f32
                    .min(logical_width * 0.40625)
                    .min((viewport_height - 24.0).max(120.0))
            } else {
                560.0_f32
                    .min(logical_width - if compact { 64.0 } else { 96.0 })
                    .min((viewport_height - 12.0 - cover_gap - visible_info_height).max(132.0))
            };
            let horizontal_inner = 2.0_f32.mul_add(-margin, logical_width);
            let info_width = if wide {
                horizontal_inner - cover_size - 64.0
            } else {
                640.0_f32.min(horizontal_inner)
            };
            let info_y = if wide {
                ((viewport_height - info_height) / 2.0).max(0.0)
            } else {
                12.0 + cover_size + cover_gap
            };
            let transport_y = if ultra_compact && wide {
                40.0
            } else if compact {
                104.0
            } else {
                256.0
            };
            let x = if wide {
                margin + cover_size + 64.0 + info_width / 2.0
            } else {
                logical_width / 2.0
            };
            let y = margin + 64.0 + content_gap + info_y + transport_y + 52.0;
            actions.borrow_mut().clear();
            click_at(scaled_ui, x, y);
            assert_eq!(
                actions.borrow().as_slice(),
                ["entity:media_pause"],
                "primary transport must be visible and clickable at {}% scale in {width}x{height}",
                scale * 100.0,
            );
        }
    }

    // The queue options button opens a real overlay from a result card. A large pixel delta
    // confirms the pointer reached the menu rather than only touching the card surface.
    for scheme in PALETTES {
        for dark in [false, true] {
            for contrast in [false, true] {
                ui.set_color_scheme(scheme.into());
                ui.set_dark_mode(dark);
                ui.set_increased_contrast(contrast);
                for (orientation, width, height) in SIZES {
                    install_player(&ui, &media, &cover);
                    render_library_case(&ui, "library-results");
                    let before = render(&ui, &window, width, height);
                    let (x, y) = if width > height {
                        (386.0, 600.0)
                    } else {
                        (350.0, 628.0)
                    };
                    click_at(&ui, x, y);
                    let pixels = render(&ui, &window, width, height);
                    assert!(
                        different_pixels(&before, &pixels) > 10_000,
                        "queue menu must open in {orientation}"
                    );
                    save_png(
                        &directory.join(screenshot_name(
                            "queue",
                            scheme,
                            dark,
                            contrast,
                            orientation,
                        )),
                        &pixels,
                        width,
                        height,
                    );
                    click_at(&ui, 10.0, 110.0);
                }
            }
        }
    }
    // Run drag interactions after static frames so their optimistic values do not
    // leak into the screenshot fixtures.
    pointer_interactions(&ui, &window, &cover);
}
