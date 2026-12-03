//! Native, local media-player preview with a small in-memory Home Assistant stub.
//!
//! Run with `cargo run -p njorun-simulator --example player_demo --features qualification`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::error::Error;
use std::rc::Rc;

use njorun_app_core::controls;
use njorun_app_core::{
    ConnectionStatus, Dashboard, EntityDomain, EntityTile, HaEntityState, Room, RoomId,
};
use serde_json::{Value, json};
use slint::{
    ComponentHandle, Image, LogicalSize, ModelRc, Rgb8Pixel, SharedPixelBuffer, SharedString,
    VecModel,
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
#[allow(dead_code)] // Generic entity response paths are not used by this player fixture.
mod control_adapter;

const ALL_FEATURES: u64 = (1 << 23) - 1;

fn player() -> EntityTile {
    fixture(
        "media_player.studio",
        "Studio speakers",
        "playing",
        ALL_FEATURES,
        json!({
            "supported_features": ALL_FEATURES,
            "media_title": "Blue Train",
            "media_artist": "John Coltrane",
            "media_album_name": "Blue Train",
            "source": "Local library",
            "source_list": ["Local library", "Radio", "Turntable"],
            "sound_mode": "studio",
            "sound_mode_list": ["studio", "movie", "night"],
            "media_position": 75,
            "media_duration": 240,
            "volume_level": 0.42,
            "is_volume_muted": false,
            "shuffle": false,
            "repeat": "all",
            "group_members": [],
        }),
    )
}

fn fixture(
    entity_id: &str,
    name: &str,
    state_name: &str,
    features: u64,
    attributes: Value,
) -> EntityTile {
    let mut attributes = match attributes {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    attributes.insert("supported_features".to_owned(), json!(features));
    EntityTile {
        entity_id: entity_id.to_owned(),
        name: name.to_owned(),
        icon: None,
        domain: EntityDomain::MediaPlayer,
        state: Some(HaEntityState {
            entity_id: entity_id.to_owned(),
            state: state_name.to_owned(),
            attributes: attributes.into_iter().collect::<BTreeMap<_, _>>(),
            last_updated: Some("2026-11-14T10:00:00Z".to_owned()),
            last_changed: Some("2026-11-14T09:58:00Z".to_owned()),
        }),
        is_stale: false,
        command_enabled: true,
        action_feedback: None,
    }
}

fn dashboard(selected: &EntityTile) -> Dashboard {
    let peers = [
        fixture(
            "media_player.kitchen",
            "Kitchen speaker",
            "idle",
            524_288,
            json!({}),
        ),
        fixture(
            "media_player.office",
            "Office speaker",
            "playing",
            524_288,
            json!({}),
        ),
    ];
    Dashboard {
        connection: ConnectionStatus::Ready,
        is_stale: false,
        rooms: vec![Room {
            id: RoomId::Area("music-room".to_owned()),
            name: "Music room".to_owned(),
            entities: std::iter::once(selected.clone()).chain(peers).collect(),
        }],
    }
}

fn details(tile: &EntityTile) -> DetailsItem {
    DetailsItem {
        entity_id: tile.entity_id.clone().into(),
        name: tile.name.clone().into(),
        value: tile.state_value().unwrap_or("unknown").into(),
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
        playing: tile.state_value() == Some("playing"),
        has_volume: false,
        needs_code: false,
        actions: ModelRc::default(),
        camera_image: Image::default(),
        camera_loading: false,
    }
}

#[allow(clippy::cast_possible_truncation)] // Coordinates are strictly below 128; their sum is below 255.
fn abstract_cover() -> Image {
    let mut pixels = SharedPixelBuffer::<Rgb8Pixel>::new(128, 128);
    let data = pixels.make_mut_bytes();
    for y in 0..128_u32 {
        for x in 0..128_u32 {
            let offset = usize::try_from((y * 128 + x) * 3).expect("pixel offset fits usize");
            let stripe = ((x + y) / 16) % 2 == 0;
            data[offset] = if stripe { 36 + (x as u8 / 2) } else { 214 };
            data[offset + 1] = if stripe { 72 + (y as u8 / 2) } else { 46 };
            data[offset + 2] = if stripe {
                170
            } else {
                76 + ((x + y) as u8 / 3)
            };
        }
    }
    Image::from_rgb8(pixels)
}

fn sync_player(ui: &MainWindow, tile: &EntityTile, rooms: &Dashboard, cover: &Image) {
    ui.set_details_data(details(tile));
    ui.set_entity_image(cover.clone());
    ui.set_image_status("".into());
    control_adapter::render(ui, Some(tile), false);
    control_adapter::render_media_groups(ui, Some(rooms), Some(tile));
}

fn update_attribute(tile: &mut EntityTile, key: &str, value: Value) {
    if let Some(state) = &mut tile.state {
        state.attributes.insert(key.to_owned(), value);
    }
}

fn set_state(tile: &mut EntityTile, value: &str) {
    if let Some(state) = &mut tile.state {
        value.clone_into(&mut state.state);
    }
}

fn apply_service(tile: &mut EntityTile, service: &str, data: &Value) {
    match service {
        "media_play" => set_state(tile, "playing"),
        "media_pause" => set_state(tile, "paused"),
        "media_stop" => set_state(tile, "idle"),
        "turn_on" => set_state(tile, "on"),
        "turn_off" => set_state(tile, "off"),
        "volume_set" => {
            if let Some(value) = data.get("volume_level") {
                update_attribute(tile, "volume_level", value.clone());
            }
        }
        "volume_mute" => {
            if let Some(value) = data.get("is_volume_muted") {
                update_attribute(tile, "is_volume_muted", value.clone());
            }
        }
        "volume_up" | "volume_down" => {
            let current = tile
                .state
                .as_ref()
                .and_then(|state| state.attributes.get("volume_level"))
                .and_then(Value::as_f64)
                .unwrap_or(0.42);
            let delta = if service == "volume_up" { 0.05 } else { -0.05 };
            update_attribute(
                tile,
                "volume_level",
                json!((current + delta).clamp(0.0, 1.0)),
            );
        }
        "media_seek" => {
            if let Some(value) = data.get("seek_position") {
                update_attribute(tile, "media_position", value.clone());
            }
        }
        "shuffle_set" => {
            if let Some(value) = data.get("shuffle") {
                update_attribute(tile, "shuffle", value.clone());
            }
        }
        "repeat_set" => {
            if let Some(value) = data.get("repeat") {
                update_attribute(tile, "repeat", value.clone());
            }
        }
        "select_source" => {
            if let Some(value) = data.get("source") {
                update_attribute(tile, "source", value.clone());
            }
        }
        "select_sound_mode" => {
            if let Some(value) = data.get("sound_mode") {
                update_attribute(tile, "sound_mode", value.clone());
            }
        }
        "join" => {
            if let Some(value) = data.get("group_members") {
                update_attribute(tile, "group_members", value.clone());
            }
        }
        "unjoin" => update_attribute(tile, "group_members", json!([])),
        "clear_playlist" => update_attribute(tile, "media_title", json!("Queue cleared")),
        "media_next_track" | "media_previous_track" => {
            update_attribute(tile, "media_title", json!("Blue Train · alternate take"));
        }
        "play_media" => {
            set_state(tile, "playing");
            update_attribute(tile, "media_position", json!(0));
            if let Some(media_id) = data.get("media_content_id") {
                update_attribute(tile, "media_title", media_id.clone());
            }
        }
        _ => {}
    }
    tile.action_feedback = None;
}

fn apply_action(
    ui: &MainWindow,
    tile: &Rc<RefCell<EntityTile>>,
    rooms: &Dashboard,
    cover: &Image,
    key: &str,
    raw: &str,
) {
    let Some(ui_action) = control_adapter::action(&tile.borrow(), key, raw) else {
        ui.set_entity_error(format!("Unsupported control action: {key}").into());
        return;
    };
    let njorun_app_core::DetailAction::Entity { key, argument } = ui_action else {
        return;
    };
    let mut current = tile.borrow_mut();
    let Ok((kind, call)) = controls::plan(&current, &key, &argument) else {
        ui.set_entity_error("The media action was rejected by the fixture".into());
        return;
    };
    let before = current.state_value().unwrap_or("unknown").to_owned();
    apply_service(&mut current, call.service, &call.data);
    if let njorun_app_core::ActionKind::Playback(target) = kind {
        set_state(
            &mut current,
            match target {
                njorun_app_core::PlaybackTarget::Playing => "playing",
                njorun_app_core::PlaybackTarget::Paused => "paused",
            },
        );
    }
    if before != current.state_value().unwrap_or("unknown") {
        update_attribute(&mut current, "media_position_updated_at", Value::Null);
    }
    let snapshot = current.clone();
    drop(current);
    ui.set_entity_error("".into());
    sync_player(ui, &snapshot, rooms, cover);
}

fn strings(values: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        values.into_iter().map(Into::into).collect::<Vec<_>>(),
    ))
}

fn library_response(title: &str, base_id: &str) -> Value {
    let children = (1..=8)
        .map(|index| {
            let album = index == 1 || index == 4;
            json!({
                "media_content_id": format!("{base_id}/{index}"),
                "media_content_type": if album { "album" } else { "track" },
                "title": if album { format!("Blue Train {index}") } else { format!("Locomotion {index}") },
                "can_expand": album,
                "can_play": true,
                "thumbnail": format!("demo://cover/{index}"),
            })
        })
        .collect::<Vec<_>>();
    json!({"response":{"title":title,"children":children}})
}

fn local_query_response(key: &str, argument: &str) -> Result<Value, String> {
    let value = serde_json::from_str::<Value>(argument)
        .map_err(|_| "The local media query argument was invalid".to_owned())?;
    if key == "media_search" {
        let query = value
            .get("search_query")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if query.eq_ignore_ascii_case("error") {
            return Err("The local media search returned a fixture error".to_owned());
        }
        return Ok(library_response(
            &format!("Search results: {query}"),
            "search",
        ));
    }
    let id = value
        .get("media_content_id")
        .and_then(Value::as_str)
        .unwrap_or("library");
    if id == "fixture-error" {
        return Err("The local media browse returned a fixture error".to_owned());
    }
    let title = if id == "library" || id == "{}" {
        "Music library"
    } else {
        id
    };
    Ok(library_response(title, id))
}

#[allow(clippy::too_many_lines)] // Keep fixture callback wiring together.
fn main() -> Result<(), Box<dyn Error>> {
    let tile = Rc::new(RefCell::new(player()));
    let rooms = dashboard(&tile.borrow());
    let cover = abstract_cover();
    let ui = MainWindow::new()?;
    ui.window().set_size(LogicalSize::new(1280.0, 800.0));
    ui.set_boot_screen(false);
    ui.set_connection_ready(true);
    ui.set_german(false);
    ui.set_dark_mode(false);
    ui.set_color_scheme("njorun".into());
    ui.set_increased_contrast(false);
    ui.set_reduced_motion(true);
    ui.set_details_open(true);
    ui.set_details_fullscreen(true);
    ui.set_media_section("player".into());
    ui.set_media_browse_path(strings(vec!["{}".to_owned()]));
    ui.set_media_browse_titles(strings(vec!["Music library".to_owned()]));
    ui.set_media_page(0);
    sync_player(&ui, &tile.borrow(), &rooms, &cover);
    control_adapter::install_media_navigation(&ui);
    ui.show()?;

    let weak = ui.as_weak();
    let tile_for_action = Rc::clone(&tile);
    let rooms_for_action = rooms.clone();
    let cover_for_action = cover.clone();
    ui.on_detail_action(move |entity_id, key, argument| {
        if entity_id == tile_for_action.borrow().entity_id
            && let Some(ui) = weak.upgrade()
        {
            apply_action(
                &ui,
                &tile_for_action,
                &rooms_for_action,
                &cover_for_action,
                key.as_str(),
                argument.as_str(),
            );
        }
    });

    let weak = ui.as_weak();
    let tile_for_submit = Rc::clone(&tile);
    let rooms_for_submit = rooms;
    let cover_for_submit = cover.clone();
    ui.on_control_submit(move |entity_id, key, fields| {
        if entity_id == tile_for_submit.borrow().entity_id
            && let Some(ui) = weak.upgrade()
            && let Ok(argument) = control_adapter::form_argument(&fields)
        {
            apply_action(
                &ui,
                &tile_for_submit,
                &rooms_for_submit,
                &cover_for_submit,
                &format!("entity:{}", key.as_str()),
                &argument.to_string(),
            );
        }
    });

    let weak = ui.as_weak();
    let cover_for_query = cover;
    ui.on_media_query(move |entity_id, key, argument, generation| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if entity_id != "media_player.studio" {
            control_adapter::media_query_error(
                &ui,
                entity_id.as_str(),
                generation,
                "The local preview has no player with that entity ID",
            );
            return;
        }
        match local_query_response(key.as_str(), argument.as_str()) {
            Ok(response) => {
                control_adapter::media_query_response(
                    &ui,
                    entity_id.as_str(),
                    generation,
                    &response,
                );
                while let Some((index, url)) = control_adapter::next_media_thumbnail(&ui) {
                    let _ = control_adapter::apply_media_thumbnail(
                        &ui,
                        index,
                        &url,
                        cover_for_query.clone(),
                    );
                }
            }
            Err(message) => {
                control_adapter::media_query_error(&ui, entity_id.as_str(), generation, &message);
            }
        }
    });

    let weak = ui.as_weak();
    ui.on_virtual_key(move |value| {
        if let Some(ui) = weak.upgrade() {
            control_adapter::virtual_key(&ui, value.as_str());
        }
    });

    eprintln!(
        "Player preview ready: use the source, rooms, library, queue, and transport controls."
    );
    slint::run_event_loop()?;
    Ok(())
}
