//! Shared Slint control mapping; also compiled by the P4 frontend.

#![allow(clippy::redundant_pub_crate)] // The P4 frontend calls this shared module from its sibling main module.

use super::{
    ClimateData, ControlItem, EntityPresentationData, HistoryPoint, InputItem, MainWindow,
    PlayerData, ResultItem,
};
use njorun_app_core::controls::{self, ControlKind, ControlSpec, InputKind};
use njorun_app_core::{DetailAction, EntityDomain, EntityTile};
use serde_json::{Map, Value};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

const MAX_MEDIA_BROWSE_DEPTH: usize = 32;
const MAX_RESPONSE_ROWS: usize = 200;

fn attribute<'a>(tile: &'a EntityTile, key: &str) -> Option<&'a Value> {
    tile.state.as_ref()?.attributes.get(key)
}

fn numeric_attribute(tile: &EntityTile, key: &str) -> Option<f64> {
    attribute(tile, key)?
        .as_f64()
        .filter(|value| value.is_finite())
}

fn text_attribute(tile: &EntityTile, key: &str) -> String {
    attribute(tile, key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn decimal(value: f64, step: f64, german: bool) -> String {
    let precision = if step.fract().abs() < f64::EPSILON {
        0
    } else if (step * 10.0).fract().abs() < f64::EPSILON {
        1
    } else {
        2
    };
    let value = format!("{value:.precision$}");
    if german {
        value.replace('.', ",")
    } else {
        value
    }
}

fn climate_action(value: &str, german: bool) -> String {
    match (value, german) {
        ("heating", true) => "Heizt",
        ("cooling", true) => "Kühlt",
        ("drying", true) => "Entfeuchtet",
        ("fan", true) => "Lüftet",
        ("idle", true) => "Leerlauf",
        ("off", true) => "Aus",
        ("heat", true) => "Heizen",
        ("cool", true) => "Kühlen",
        ("heat_cool", true) => "Heizen/Kühlen",
        ("dry", true) => "Entfeuchten",
        ("fan_only", true) => "Lüften",
        ("heating", false) => "Heating",
        ("cooling", false) => "Cooling",
        ("drying", false) => "Drying",
        ("fan", false) => "Fan",
        ("idle", false) => "Idle",
        ("off", false) => "Off",
        ("heat", false) => "Heat",
        ("cool", false) => "Cool",
        ("heat_cool", false) => "Heat/Cool",
        ("dry", false) => "Dry",
        ("fan_only", false) => "Fan only",
        (other, _) => other,
    }
    .replace('_', " ")
}

/// Bounded thermostat presentation shared by the simulator and embedded frontend.
#[allow(clippy::cast_possible_truncation)] // Slint exposes float properties as f32.
pub(crate) fn climate_data(tile: &EntityTile, german: bool) -> ClimateData {
    if tile.domain != njorun_app_core::EntityDomain::Climate {
        return ClimateData::default();
    }
    let minimum = numeric_attribute(tile, "min_temp").unwrap_or(7.0);
    let maximum = numeric_attribute(tile, "max_temp").unwrap_or(35.0);
    let step = numeric_attribute(tile, "target_temp_step")
        .or_else(|| numeric_attribute(tile, "precision"))
        .unwrap_or(0.5)
        .abs()
        .max(0.1);
    let unit = text_attribute(tile, "temperature_unit");
    let unit = if unit.is_empty() {
        "°".to_owned()
    } else {
        unit
    };
    let current = numeric_attribute(tile, "current_temperature");
    let target = numeric_attribute(tile, "temperature");
    let low = numeric_attribute(tile, "target_temp_low");
    let high = numeric_attribute(tile, "target_temp_high");
    let range = low.is_some() && high.is_some();
    let target_text = if let (Some(low), Some(high)) = (low, high) {
        format!(
            "{}–{} {unit}",
            decimal(low, step, german),
            decimal(high, step, german)
        )
    } else {
        target
            .map(|value| format!("{} {unit}", decimal(value, step, german)))
            .unwrap_or_default()
    };
    let controls = controls::for_entity(tile, german);
    let set_temperature = controls
        .iter()
        .find(|control| control.key == "set_temperature");
    let can_adjust = !range
        && target.is_some()
        && set_temperature.is_some_and(|control| control.enabled)
        && tile.is_available()
        && !tile.is_stale
        && tile.command_enabled;
    let can_adjust_range = range
        && controls
            .iter()
            .any(|control| control.key == "set_temperature_range" && control.enabled)
        && tile.is_available()
        && !tile.is_stale
        && tile.command_enabled;
    let mode = tile
        .state
        .as_ref()
        .map(|state| climate_action(&state.state, german))
        .unwrap_or_default();
    let action = text_attribute(tile, "hvac_action");
    let action = if action.is_empty() {
        mode.clone()
    } else {
        climate_action(&action, german)
    };
    let humidity = numeric_attribute(tile, "current_humidity")
        .map(|value| format!("{}%", decimal(value, 1.0, german)))
        .unwrap_or_default();
    ClimateData {
        current: current
            .map(|value| format!("{} {unit}", decimal(value, 0.1, german)))
            .unwrap_or_default()
            .into(),
        current_known: current.is_some(),
        current_value: current.unwrap_or(minimum) as f32,
        target: target_text.into(),
        target_known: target.is_some() || range,
        target_value: target.unwrap_or(minimum) as f32,
        range,
        low_value: low.unwrap_or(minimum) as f32,
        high_value: high.unwrap_or(maximum) as f32,
        minimum: minimum as f32,
        maximum: maximum as f32,
        step: step as f32,
        unit: unit.into(),
        action: action.into(),
        mode: mode.into(),
        preset: text_attribute(tile, "preset_mode").into(),
        humidity: humidity.into(),
        can_adjust,
        can_adjust_range,
    }
}

pub(crate) fn media_metadata(tile: &EntityTile) -> (String, String) {
    if tile.domain != njorun_app_core::EntityDomain::MediaPlayer {
        return (String::new(), String::new());
    }
    (
        text_attribute(tile, "media_title"),
        text_attribute(tile, "media_artist"),
    )
}

pub(crate) fn entity_category(tile: &EntityTile) -> &'static str {
    use njorun_app_core::EntityDomain;
    match tile.domain {
        EntityDomain::Light => "lighting",
        EntityDomain::MediaPlayer => "media",
        EntityDomain::Climate
        | EntityDomain::Humidifier
        | EntityDomain::Fan
        | EntityDomain::AirQuality
        | EntityDomain::Weather => "climate",
        EntityDomain::Sensor
            if attribute(tile, "device_class")
                .and_then(Value::as_str)
                .is_some_and(|class| {
                    matches!(
                        class,
                        "temperature"
                            | "humidity"
                            | "carbon_dioxide"
                            | "carbon_monoxide"
                            | "volatile_organic_compounds"
                            | "volatile_organic_compounds_parts"
                            | "pm1"
                            | "pm10"
                            | "pm25"
                            | "pressure"
                            | "atmospheric_pressure"
                            | "aqi"
                    )
                }) =>
        {
            "climate"
        }
        _ => "other",
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Null => String::new(),
        _ => value.to_string(),
    }
}

fn strings(values: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        values.into_iter().map(Into::into).collect::<Vec<_>>(),
    ))
}

const fn presentation_family(domain: EntityDomain) -> &'static str {
    use EntityDomain as D;
    match domain {
        D::Switch | D::InputBoolean | D::Automation | D::Group => "toggle",
        D::Scene | D::Script | D::Button | D::InputButton => "trigger",
        D::Sensor
        | D::BinarySensor
        | D::DeviceTracker
        | D::Person
        | D::AirQuality
        | D::Event
        | D::GeoLocation
        | D::Zone
        | D::Sun => "measurement",
        D::Number | D::InputNumber | D::Counter => "numeric",
        D::Select | D::InputSelect => "choice",
        D::Text | D::InputText | D::Date | D::Time | D::Datetime | D::InputDatetime | D::Timer => {
            "value"
        }
        D::Light | D::Fan | D::Cover | D::Humidifier | D::WaterHeater | D::Valve => "environment",
        D::Lock | D::AlarmControlPanel | D::Siren | D::Update => "security",
        D::Vacuum | D::LawnMower | D::Remote => "appliance",
        D::Weather | D::Calendar | D::Todo | D::Schedule => "collection",
        D::Camera | D::Image | D::ImageProcessing => "image",
        D::AssistSatellite
        | D::Conversation
        | D::Stt
        | D::Tts
        | D::WakeWord
        | D::AiTask
        | D::Notify
        | D::Infrared
        | D::RadioFrequency => "provider",
        D::Climate => "climate",
        D::MediaPlayer => "media",
    }
}

fn domain_label(domain: EntityDomain, german: bool) -> String {
    use EntityDomain as D;
    let raw = match (domain, german) {
        (D::Light, true) => "Licht",
        (D::Switch, true) => "Schalter",
        (D::Scene, true) => "Szene",
        (D::Sensor, true) => "Sensor",
        (D::BinarySensor, true) => "Binärsensor",
        (D::Fan, true) => "Ventilator",
        (D::Lock, true) => "Schloss",
        (D::MediaPlayer, true) => "Medienplayer",
        (D::Camera, true) => "Kamera",
        (D::AlarmControlPanel, true) => "Alarmanlage",
        (D::Script, true) => "Skript",
        (D::Automation, true) => "Automation",
        (D::InputBoolean, true) => "Boolean-Helfer",
        (D::Button, true) => "Taste",
        (D::InputButton, true) => "Tasten-Helfer",
        (D::Number, true) => "Zahl",
        (D::InputNumber, true) => "Zahlen-Helfer",
        (D::Select, true) => "Auswahl",
        (D::InputSelect, true) => "Auswahl-Helfer",
        (D::Climate, true) => "Raumklima",
        (D::Cover, true) => "Abdeckung",
        (D::Humidifier, true) => "Luftbefeuchter",
        (D::WaterHeater, true) => "Warmwasser",
        (D::Valve, true) => "Ventil",
        (D::Vacuum, true) => "Staubsauger",
        (D::LawnMower, true) => "Mähroboter",
        (D::Siren, true) => "Sirene",
        (D::Remote, true) => "Fernbedienung",
        (D::Weather, true) => "Wetter",
        (D::Calendar, true) => "Kalender",
        (D::Todo, true) => "Aufgaben",
        (D::DeviceTracker, true) => "Gerätetracker",
        (D::AirQuality, true) => "Luftqualität",
        (D::Event, true) => "Ereignis",
        (D::Image, true) => "Bild",
        (D::GeoLocation, true) => "Geostandort",
        (D::Text, true) => "Text",
        (D::Date, true) => "Datum",
        (D::Datetime, true) => "Datum und Zeit",
        (D::Time, true) => "Uhrzeit",
        (D::Update, true) => "Aktualisierung",
        (D::AssistSatellite, true) => "Assist-Satellit",
        (D::Conversation, true) => "Unterhaltung",
        (D::Stt, true) => "Spracherkennung",
        (D::Tts, true) => "Sprachausgabe",
        (D::WakeWord, true) => "Aktivierungswort",
        (D::AiTask, true) => "KI-Aufgabe",
        (D::Notify, true) => "Benachrichtigung",
        (D::ImageProcessing, true) => "Bildverarbeitung",
        (D::Infrared, true) => "Infrarot",
        (D::RadioFrequency, true) => "Funk",
        (D::Person, true) => "Person",
        (D::Zone, true) => "Zone",
        (D::Sun, true) => "Sonne",
        (D::Group, true) => "Gruppe",
        (D::Counter, true) => "Zähler",
        (D::Timer, true) => "Timer",
        (D::Schedule, true) => "Zeitplan",
        (D::InputText, true) => "Text-Helfer",
        (D::InputDatetime, true) => "Datum/Zeit-Helfer",
        _ => domain.service_domain(),
    };
    let mut label = raw.replace('_', " ");
    if let Some(first) = label.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    label
}

#[allow(clippy::too_many_lines)] // Consequence-aware grouping is kept as one auditable domain table.
fn presentation_group(tile: &EntityTile, spec: &ControlSpec) -> &'static str {
    if matches!(spec.group, "transport" | "explanation") {
        return spec.group;
    }
    let state = tile.state_value().unwrap_or("unknown");
    if tile.domain == EntityDomain::AlarmControlPanel {
        return match spec.key {
            "trigger" => "danger",
            "disarm" if state != "disarmed" => "primary",
            key if key.starts_with("arm_") && state == "disarmed" => "primary",
            _ => "secondary",
        };
    }
    if tile.domain == EntityDomain::Siren {
        return match (spec.key, state) {
            ("turn_off", "on") => "primary",
            ("turn_on", "off") => "danger",
            _ => "secondary",
        };
    }
    if tile.domain == EntityDomain::Lock {
        return match spec.key {
            "open" => "danger",
            _ if spec.enabled => "primary",
            _ => "secondary",
        };
    }
    if matches!(tile.domain, EntityDomain::Cover | EntityDomain::Valve) {
        return match (spec.key, state) {
            ("open", "closed") | ("close", "open") | ("position" | "tilt_position", _) => "primary",
            ("stop", "opening" | "closing") => "danger-primary",
            _ => "secondary",
        };
    }
    if tile.domain == EntityDomain::Vacuum {
        return match (spec.key, state) {
            ("start", "docked" | "idle" | "paused")
            | ("pause" | "stop" | "return_home", "cleaning")
            | ("fan_speed", _) => "primary",
            ("stop", "returning") => "danger-primary",
            _ => "secondary",
        };
    }
    if tile.domain == EntityDomain::LawnMower {
        return match (spec.key, state) {
            ("start", "docked" | "idle" | "paused") | ("pause" | "dock", "mowing") => "primary",
            ("stop", "mowing" | "returning") => "danger-primary",
            _ => "secondary",
        };
    }
    if tile.domain == EntityDomain::Timer {
        return match (spec.key, state) {
            ("pause" | "change", "active") | ("start", "idle" | "paused") => "primary",
            _ => "secondary",
        };
    }
    if tile.domain == EntityDomain::Remote && spec.key == "toggle" {
        return "secondary";
    }
    if tile.domain == EntityDomain::Group && spec.key == "toggle" {
        return "secondary";
    }
    if tile.domain == EntityDomain::Camera {
        return match spec.key {
            "record" => "danger-primary",
            "turn_on" | "turn_off" => "secondary",
            _ => "primary",
        };
    }
    if tile.domain == EntityDomain::Calendar {
        return match spec.key {
            "get_events" | "create_event" | "create_event_relative" => "primary",
            _ => "secondary",
        };
    }
    if tile.domain == EntityDomain::Todo {
        return match spec.key {
            "add_item" => "primary",
            _ => "secondary",
        };
    }
    if tile.domain == EntityDomain::AiTask {
        return match spec.key {
            "generate_data" => "primary",
            _ => "secondary",
        };
    }
    if tile.domain == EntityDomain::Update
        && matches!(spec.key, "install_version" | "install_with_backup")
    {
        return "secondary";
    }
    if spec.dangerous && spec.key != "install" {
        return "danger";
    }
    if matches!(
        spec.key,
        "increase_brightness"
            | "decrease_brightness"
            | "brightness_step_pct"
            | "brightness_step"
            | "increase_speed"
            | "decrease_speed"
            | "transition"
            | "effect"
            | "flash"
            | "rgb_color"
            | "color_name"
            | "hs_color"
            | "xy_color"
            | "rgbw_color"
            | "rgbww_color"
            | "white"
            | "increment"
            | "decrement"
            | "select_first"
            | "select_last"
            | "select_next"
            | "select_previous"
            | "open_tilt"
            | "close_tilt"
            | "stop_tilt"
            | "learn_command"
            | "delete_command"
            | "skip"
            | "clear_skipped"
            | "release_notes"
    ) {
        "secondary"
    } else {
        "primary"
    }
}

fn redundant_visual_action(tile: &EntityTile, spec: &ControlSpec) -> bool {
    use EntityDomain as D;
    match tile.domain {
        D::Light => matches!(spec.key, "brightness_step_pct" | "brightness_step"),
        D::Fan => matches!(spec.key, "increase_speed" | "decrease_speed"),
        D::Number | D::InputNumber | D::Counter => {
            matches!(spec.key, "increment" | "decrement")
        }
        D::Select | D::InputSelect => matches!(
            spec.key,
            "select_first" | "select_last" | "select_next" | "select_previous"
        ),
        D::MediaPlayer => matches!(spec.key, "media_volume_up" | "media_volume_down"),
        _ => false,
    }
}

fn compact_transport(tile: &EntityTile, spec: &ControlSpec) -> bool {
    spec.group == "transport"
        || (matches!(tile.domain, EntityDomain::Cover | EntityDomain::Valve)
            && matches!(spec.key, "open" | "stop" | "close"))
}

#[allow(clippy::cast_possible_truncation)] // Slint exposes visual values as f32.
fn presentation_data(
    tile: &EntityTile,
    german: bool,
    specs: &[ControlSpec],
) -> EntityPresentationData {
    let headline = hero_headline(tile, german);
    let mut attributes = njorun_app_core::presentation::detail_attributes(tile, german);
    #[allow(clippy::collapsible_if)] // P4 still builds this shared module as Rust 2021.
    if tile.domain == EntityDomain::Group {
        if let Some(count) = attribute(tile, "entity_id")
            .and_then(Value::as_array)
            .map(Vec::len)
        {
            let members = if german {
                format!("{count} Mitglieder")
            } else {
                format!("{count} members")
            };
            if attributes.is_empty() {
                attributes = members;
            } else {
                attributes = format!("{members} · {attributes}");
            }
        }
    }
    EntityPresentationData {
        domain: tile.domain.service_domain().into(),
        family: presentation_family(tile.domain).into(),
        eyebrow: domain_label(tile.domain, german).into(),
        headline: headline.into(),
        supporting: attributes.into(),
        has_secondary: specs.iter().any(|spec| {
            !compact_transport(tile, spec)
                && matches!(presentation_group(tile, spec), "secondary" | "danger")
        }),
        active: njorun_app_core::presentation::tile_active(tile),
        visual_value: numeric_attribute(tile, "current_position").unwrap_or(0.0) as f32,
    }
}

fn measurement(tile: &EntityTile, key: &str, unit: &str, german: bool) -> Option<String> {
    numeric_attribute(tile, key).map(|value| {
        let number = decimal(value, 0.1, german);
        if unit.is_empty() {
            number
        } else {
            format!("{number} {unit}")
        }
    })
}

#[allow(clippy::too_many_lines)] // All domain hero semantics remain visible in one audit table.
fn hero_headline(tile: &EntityTile, german: bool) -> String {
    use EntityDomain as D;
    if !tile.is_available() || tile.is_stale {
        return njorun_app_core::presentation::state_value(tile, german);
    }
    let state = tile.state_value().unwrap_or("unknown");
    let ready = || if german { "Bereit" } else { "Ready" }.to_owned();
    match tile.domain {
        D::Humidifier => measurement(tile, "current_humidity", "%", german)
            .or_else(|| measurement(tile, "humidity", "%", german))
            .unwrap_or_else(|| njorun_app_core::presentation::state_value(tile, german)),
        D::WaterHeater => {
            let unit = text_attribute(tile, "temperature_unit");
            let unit = if unit.is_empty() { "°" } else { unit.as_str() };
            measurement(tile, "current_temperature", unit, german)
                .or_else(|| measurement(tile, "temperature", unit, german))
                .unwrap_or_else(|| njorun_app_core::presentation::state_value(tile, german))
        }
        D::AirQuality => measurement(tile, "air_quality_index", "AQI", german)
            .or_else(|| measurement(tile, "particulate_matter_2_5", "µg/m³", german))
            .unwrap_or_else(|| njorun_app_core::presentation::state_value(tile, german)),
        D::Calendar => {
            let message = text_attribute(tile, "message");
            if message.is_empty() { ready() } else { message }
        }
        D::Weather => {
            let condition = njorun_app_core::presentation::state_value(tile, german);
            let unit = text_attribute(tile, "temperature_unit");
            measurement(tile, "temperature", &unit, german).map_or_else(
                || condition.clone(),
                |temperature| format!("{condition} · {temperature}"),
            )
        }
        D::Timer => {
            let remaining = text_attribute(tile, "remaining");
            if remaining.is_empty() {
                njorun_app_core::presentation::state_value(tile, german)
            } else {
                remaining
            }
        }
        D::Zone => state.parse::<u64>().map_or_else(
            |_| state.replace('_', " "),
            |count| match (count, german) {
                (1, true) => "1 anwesend".to_owned(),
                (1, false) => "1 present".to_owned(),
                (_, true) => format!("{count} anwesend"),
                (_, false) => format!("{count} present"),
            },
        ),
        D::Camera => if german {
            "Live-Vorschau"
        } else {
            "Live preview"
        }
        .to_owned(),
        D::Image => if german { "Bild" } else { "Image" }.to_owned(),
        D::ImageProcessing => {
            if state == "on" {
                ready()
            } else {
                state.replace('_', " ")
            }
        }
        D::AssistSatellite => match state {
            "idle" | "on" => ready(),
            "listening" => if german { "Hört zu" } else { "Listening" }.to_owned(),
            "responding" => if german { "Antwortet" } else { "Responding" }.to_owned(),
            _ => state.replace('_', " "),
        },
        D::Conversation | D::Tts | D::AiTask | D::Notify => match state {
            "on" | "idle" => ready(),
            _ => state.replace('_', " "),
        },
        D::Stt | D::WakeWord => match state {
            "on" | "idle" => if german {
                "Provider verfügbar"
            } else {
                "Provider available"
            }
            .to_owned(),
            _ => state.replace('_', " "),
        },
        D::GeoLocation => {
            let unit = text_attribute(tile, "unit_of_measurement");
            if unit.is_empty() {
                state.to_owned()
            } else {
                format!("{state} {unit}")
            }
        }
        D::Infrared | D::RadioFrequency => {
            if state == "on" {
                if german {
                    "Provider verfügbar"
                } else {
                    "Provider available"
                }
                .to_owned()
            } else {
                state.replace('_', " ")
            }
        }
        D::Group | D::Schedule => match state {
            "on" => if german { "Aktiv" } else { "Active" }.to_owned(),
            "off" => if german { "Inaktiv" } else { "Inactive" }.to_owned(),
            _ => state.replace('_', " "),
        },
        _ => njorun_app_core::presentation::state_value(tile, german),
    }
}

#[allow(clippy::cast_possible_truncation)]
fn control(tile: &EntityTile, spec: ControlSpec, available: bool) -> ControlItem {
    let group = presentation_group(tile, &spec);
    let uses_value_dial = matches!(spec.kind, ControlKind::Slider)
        && matches!(
            (tile.domain, spec.key),
            (EntityDomain::Humidifier, "humidity") | (EntityDomain::WaterHeater, "temperature")
        );
    let open = spec.kind == ControlKind::Form
        && matches!(
            tile.domain,
            EntityDomain::Script
                | EntityDomain::Text
                | EntityDomain::InputText
                | EntityDomain::Date
                | EntityDomain::Time
                | EntityDomain::Datetime
                | EntityDomain::InputDatetime
                | EntityDomain::Conversation
                | EntityDomain::Tts
                | EntityDomain::Notify
        )
        || (tile.domain == EntityDomain::Todo && spec.key == "add_item")
        || (tile.domain == EntityDomain::AiTask && spec.key == "generate_data");
    let icon_key = if matches!(tile.domain, EntityDomain::Cover | EntityDomain::Valve)
        && matches!(spec.key, "open" | "stop" | "close")
    {
        spec.key
    } else {
        spec.icon
    };
    ControlItem {
        key: spec.key.into(),
        label: spec.label.into(),
        kind: if uses_value_dial {
            "dial"
        } else {
            match spec.kind {
                ControlKind::Button => "button",
                ControlKind::Slider => "slider",
                ControlKind::Select => "select",
                ControlKind::Toggle => "toggle",
                ControlKind::Form => "form",
            }
        }
        .into(),
        value: value_text(&spec.value).into(),
        options: strings(spec.options),
        minimum: spec.minimum as f32,
        maximum: spec.maximum as f32,
        step: spec.step as f32,
        unit: spec.unit.into(),
        enabled: available && spec.enabled,
        dangerous: group.contains("danger"),
        icon_key: icon_key.into(),
        group: group.into(),
        open,
        inputs: ModelRc::new(VecModel::from(
            spec.inputs
                .into_iter()
                .map(|field| InputItem {
                    key: field.key.into(),
                    label: field.label.into(),
                    kind: match field.kind {
                        InputKind::Text => "text",
                        InputKind::Password => "password",
                        InputKind::Number => "number",
                        InputKind::Select => "select",
                        InputKind::Toggle => "toggle",
                        InputKind::Entity => "entity",
                    }
                    .into(),
                    value: value_text(&field.value).into(),
                    options: strings(field.options),
                    minimum: field.minimum as f32,
                    maximum: field.maximum as f32,
                    step: field.step as f32,
                    required: field.required,
                })
                .collect::<Vec<_>>(),
        )),
    }
}

fn display_controls(tile: &EntityTile, german: bool) -> Vec<ControlSpec> {
    if tile.domain != njorun_app_core::EntityDomain::MediaPlayer
        || (tile.is_available() && !tile.is_stale && tile.command_enabled)
    {
        return controls::for_entity(tile, german);
    }
    // Keep the advertised controls in place while disconnected or disabled. This copy is
    // presentation-only; action validation always uses the authoritative tile.
    let mut display = tile.clone();
    display.is_stale = false;
    display.command_enabled = true;
    if let (false, Some(state)) = (display.is_available(), display.state.as_mut()) {
        "paused".clone_into(&mut state.state);
    }
    let mut specs = controls::for_entity(&display, german);
    for spec in &mut specs {
        spec.enabled = false;
    }
    specs
}

pub(crate) fn render(ui: &MainWindow, tile: Option<&EntityTile>, german: bool) {
    ui.set_use_entity_controls(tile.is_some());
    ui.set_media_can_browse(tile.is_some_and(|tile| {
        tile.domain == njorun_app_core::EntityDomain::MediaPlayer
            && controls::feature(tile, 131_072)
    }));
    let enabled = tile.is_some_and(|tile| {
        tile.command_enabled
            && !tile.is_stale
            && (tile.is_available()
                || matches!(
                    tile.domain,
                    njorun_app_core::EntityDomain::Sensor
                        | njorun_app_core::EntityDomain::BinarySensor
                ))
            && !matches!(
                tile.action_feedback,
                Some(
                    njorun_app_core::ActionFeedback::AwaitingAcknowledgement { .. }
                        | njorun_app_core::ActionFeedback::AcceptedAwaitingState { .. }
                        | njorun_app_core::ActionFeedback::AcceptedAwaitingConfirmation { .. }
                )
            )
    });
    ui.set_controls_available(enabled);
    ui.set_climate_data(
        tile.map(|tile| climate_data(tile, german))
            .unwrap_or_default(),
    );
    ui.set_media_can_play(tile.is_some_and(|tile| {
        tile.domain == njorun_app_core::EntityDomain::MediaPlayer && controls::feature(tile, 512)
    }));
    let specs = tile
        .map(|tile| {
            display_controls(tile, german)
                .into_iter()
                .filter(|spec| !redundant_visual_action(tile, spec))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    ui.set_entity_presentation(
        tile.map(|tile| presentation_data(tile, german, &specs))
            .unwrap_or_default(),
    );
    if !ui.get_editing_controls() {
        let Some(tile) = tile else {
            ui.set_transport_controls(ModelRc::default());
            ui.set_seek_controls(ModelRc::default());
            ui.set_entity_controls(ModelRc::default());
            ui.set_advanced_controls(ModelRc::default());
            render_media(ui, None);
            return;
        };
        let (mut transport, other): (Vec<_>, Vec<_>) = specs
            .into_iter()
            .partition(|spec| compact_transport(tile, spec));
        transport.sort_by_key(|spec| match spec.key {
            "media_previous" | "open" => 0,
            "media_play" | "media_pause" | "stop" => 1,
            "media_next" | "close" => 2,
            "media_stop" => 3,
            _ => 4,
        });
        ui.set_transport_controls(ModelRc::new(VecModel::from(
            transport
                .into_iter()
                .map(|spec| control(tile, spec, enabled))
                .collect::<Vec<_>>(),
        )));
        let (seek, other): (Vec<_>, Vec<_>) =
            other.into_iter().partition(|spec| spec.key == "media_seek");
        ui.set_seek_controls(ModelRc::new(VecModel::from(
            seek.into_iter()
                .map(|spec| control(tile, spec, enabled))
                .collect::<Vec<_>>(),
        )));
        let (primary, advanced): (Vec<_>, Vec<_>) = if tile.domain == EntityDomain::MediaPlayer {
            (other, Vec::new())
        } else {
            other
                .into_iter()
                .partition(|spec| !matches!(presentation_group(tile, spec), "secondary" | "danger"))
        };
        ui.set_entity_controls(ModelRc::new(VecModel::from(
            primary
                .into_iter()
                .map(|spec| control(tile, spec, enabled))
                .collect::<Vec<_>>(),
        )));
        ui.set_advanced_controls(ModelRc::new(VecModel::from(
            advanced
                .into_iter()
                .map(|spec| control(tile, spec, enabled))
                .collect::<Vec<_>>(),
        )));
    }
    render_media(ui, tile);
}

#[allow(clippy::cast_possible_truncation)]
fn player_data(ui: &MainWindow, tile: &EntityTile, now: f64) -> PlayerData {
    let german = ui.get_german();
    let specs = display_controls(tile, german);
    let get = |key: &str| {
        specs
            .iter()
            .find(|s| s.key == key)
            .cloned()
            .map(|s| control(tile, s, ui.get_controls_available()))
            .unwrap_or_default()
    };
    let primary = ["media_pause", "media_play", "media_power_on", "media_stop"]
        .iter()
        .find(|key| specs.iter().any(|s| s.key == **key))
        .map_or_else(ControlItem::default, |key| get(key));
    let view = njorun_app_core::media::view(tile, now);
    let state = tile.state_value().unwrap_or("unknown");
    let status = if tile.is_stale {
        if german {
            "Verbindung unterbrochen · Veraltete Daten"
        } else {
            "Disconnected · Stale data"
        }
        .to_owned()
    } else if !tile.command_enabled {
        if german {
            "Steuerung in HA deaktiviert"
        } else {
            "Control disabled in HA"
        }
        .to_owned()
    } else if let Some(feedback) =
        njorun_app_core::presentation::feedback_value(tile.action_feedback.as_ref(), tile, german)
    {
        feedback
    } else {
        match (state, german) {
            ("playing", false) => "Playing",
            ("playing", true) => "Wird wiedergegeben",
            ("paused", false) => "Paused",
            ("paused", true) => "Pausiert",
            ("buffering", false) => "Buffering…",
            ("buffering", true) => "Wird geladen …",
            ("off", false) => "Powered off",
            ("off", true) => "Ausgeschaltet",
            ("unavailable", false) => "Player unavailable",
            ("unavailable", true) => "Player nicht erreichbar",
            ("idle" | "on" | "standby", false) => "Ready for playback",
            ("idle" | "on" | "standby", true) => "Bereit für Wiedergabe",
            (_, false) => "State unknown",
            (_, true) => "Zustand unbekannt",
        }
        .to_owned()
    };
    PlayerData {
        state: state.into(),
        status: status.into(),
        source: view.source.unwrap_or_default().into(),
        duration: view.duration_seconds.unwrap_or(0.0) as f32,
        position_known: view.elapsed_seconds.is_some(),
        can_enqueue: controls::feature(tile, 2_097_152),
        primary,
        previous: get("media_previous"),
        next: get("media_next"),
        volume: get("media_volume"),
        mute: get("media_mute"),
        shuffle: get("media_shuffle"),
        repeat: get("media_repeat"),
        can_seek: specs.iter().any(|s| s.key == "media_seek"),
        can_source: specs.iter().any(|s| s.key == "media_source"),
        can_group: specs.iter().any(|s| s.key == "media_join"),
        can_search: specs.iter().any(|s| s.key == "media_search"),
    }
}

pub(crate) fn render_media_groups(
    ui: &MainWindow,
    dashboard: Option<&njorun_app_core::Dashboard>,
    selected: Option<&EntityTile>,
) {
    let Some(selected) =
        selected.filter(|tile| tile.domain == njorun_app_core::EntityDomain::MediaPlayer)
    else {
        ui.set_media_groups(ModelRc::default());
        return;
    };
    let current: Vec<String> = controls::attribute(selected, "group_members")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|id| *id != selected.entity_id)
        .take(31)
        .map(str::to_owned)
        .collect();
    let german = ui.get_german();
    let rows = dashboard
        .into_iter()
        .flat_map(|d| &d.rooms)
        .flat_map(|room| {
            room.entities
                .iter()
                .filter(|tile| {
                    tile.entity_id != selected.entity_id
                        && tile.domain == njorun_app_core::EntityDomain::MediaPlayer
                        && controls::feature(tile, 524_288)
                })
                .map(|tile| {
                    let member = current.contains(&tile.entity_id);
                    let enabled =
                        tile.is_available() && !tile.is_stale && tile.command_enabled && !member;
                    let mut members = current.clone();
                    if enabled {
                        members.push(tile.entity_id.clone());
                    }
                    ResultItem {
                        title: tile.name.clone().into(),
                        subtitle: if member {
                            if german { "Verbunden" } else { "Grouped" }.to_owned()
                        } else {
                            room.name.clone()
                        }
                        .into(),
                        action: if enabled { "media_join" } else { "" }.into(),
                        argument: serde_json::json!({"group_members":members})
                            .to_string()
                            .into(),
                        ..ResultItem::default()
                    }
                })
        })
        .take(64)
        .collect::<Vec<_>>();
    ui.set_media_groups(ModelRc::new(VecModel::from(rows)));
}

pub(crate) fn render_media(ui: &MainWindow, tile: Option<&EntityTile>) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    let media = tile
        .filter(|tile| tile.domain == njorun_app_core::EntityDomain::MediaPlayer)
        .map(|tile| njorun_app_core::media::view(tile, now));
    ui.set_player_data(
        tile.filter(|tile| tile.domain == njorun_app_core::EntityDomain::MediaPlayer)
            .map(|tile| player_data(ui, tile, now))
            .unwrap_or_default(),
    );
    #[allow(clippy::cast_possible_truncation)]
    let position = media
        .as_ref()
        .and_then(|view| view.elapsed_seconds)
        .unwrap_or(0.0) as f32;
    ui.set_media_position(position);
    ui.set_media_title(
        media
            .as_ref()
            .and_then(|view| view.title.as_deref())
            .unwrap_or("")
            .into(),
    );
    ui.set_media_artist(
        media
            .as_ref()
            .and_then(|view| view.artist.as_deref())
            .unwrap_or("")
            .into(),
    );
    ui.set_media_album(
        media
            .as_ref()
            .and_then(|view| view.album.as_deref())
            .unwrap_or("")
            .into(),
    );
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let format_time = |seconds: f64| {
        let seconds = seconds.max(0.0).floor() as u64;
        format!("{}:{:02}", seconds / 60, seconds % 60)
    };
    ui.set_media_timing(
        media
            .as_ref()
            .and_then(|view| {
                view.elapsed_seconds.map(|elapsed| {
                    view.duration_seconds.map_or_else(
                        || format_time(elapsed),
                        |duration| format!("{} / {}", format_time(elapsed), format_time(duration)),
                    )
                })
            })
            .unwrap_or_default()
            .into(),
    );
}

pub(crate) fn action(tile: &EntityTile, key: &str, argument: &str) -> Option<DetailAction> {
    if let Some(key) = key.strip_prefix("entity:") {
        let spec = controls::for_entity(tile, false)
            .into_iter()
            .find(|spec| spec.key == key)?;
        let argument = if spec.kind == ControlKind::Select {
            Value::String(argument.into())
        } else if argument.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(argument).unwrap_or_else(|_| Value::String(argument.into()))
        };
        Some(DetailAction::Entity {
            key: key.into(),
            argument,
        })
    } else {
        DetailAction::from_ui(key, argument, tile.domain)
    }
}

pub(crate) fn initial_detail_query(tile: &EntityTile) -> Option<(&'static str, String)> {
    if !tile.is_available() || tile.is_stale {
        return None;
    }
    match tile.domain {
        EntityDomain::Sensor | EntityDomain::BinarySensor => {
            Some(("entity:history", "null".to_owned()))
        }
        EntityDomain::Weather => controls::for_entity(tile, false)
            .into_iter()
            .find(|spec| spec.key == "get_forecasts")
            .and_then(|spec| {
                let forecast = spec
                    .options
                    .iter()
                    .find(|option| option.as_str() == "daily")
                    .or_else(|| spec.options.first())?
                    .clone();
                Some(("entity:get_forecasts", forecast))
            }),
        EntityDomain::Calendar => Some((
            "entity:get_events",
            serde_json::json!({"duration":"P7D"}).to_string(),
        )),
        EntityDomain::Todo => Some(("entity:get_items", "{}".to_owned())),
        EntityDomain::Schedule => Some(("entity:get_schedule", "{}".to_owned())),
        _ => None,
    }
}

pub(crate) fn form_argument(fields: &ModelRc<InputItem>) -> Result<Value, &'static str> {
    let mut values = Map::new();
    for field in fields.iter() {
        if field.value.trim().is_empty() {
            if field.required {
                return Err("Complete the required fields");
            }
            continue;
        }
        let value = match field.kind.as_str() {
            "number" => {
                let number = field
                    .value
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .ok_or("Enter a valid number")?;
                Value::from(number)
            }
            "toggle" => Value::Bool(field.value == "true"),
            _ => Value::String(field.value.to_string()),
        };
        values.insert(field.key.to_string(), value);
    }
    Ok(Value::Object(values))
}

pub(crate) fn virtual_key(ui: &MainWindow, value: &str) {
    use slint::platform::{Key, WindowEvent};
    let text: SharedString = match value {
        "backspace" => Key::Backspace.into(),
        "left" => Key::LeftArrow.into(),
        "right" => Key::RightArrow.into(),
        "submit" => Key::Return.into(),
        _ => value.into(),
    };
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

/// Wire the media library's browse stack to its independently correlated query pipeline.
#[allow(clippy::too_many_lines)] // Keep the bounded navigation policy beside its callback wiring.
pub(crate) fn install_media_navigation(ui: &MainWindow) {
    let weak = ui.as_weak();
    ui.on_media_navigate(move |key, argument, title| {
        let Some(ui) = weak.upgrade() else {
            return;
        };

        if key == "enqueue" {
            let entity_id = ui.get_details_data().entity_id;
            if entity_id.is_empty() {
                return;
            }
            let mode = title.as_str();
            if !matches!(mode, "replace" | "next" | "add" | "play") {
                ui.set_entity_error(
                    localized(
                        ui.get_german(),
                        "Invalid playback mode",
                        "Ungültiger Wiedergabemodus",
                    )
                    .into(),
                );
                return;
            }
            let Ok(mut value) = serde_json::from_str::<Value>(argument.as_str()) else {
                return;
            };
            let Some(data) = value.as_object_mut() else {
                return;
            };
            data.insert("enqueue".to_owned(), Value::String(mode.to_owned()));
            ui.invoke_detail_action(
                entity_id,
                "entity:media_play_item".into(),
                value.to_string().into(),
            );
            return;
        }

        if ui.get_media_query_busy() {
            return;
        }

        let entity_id = ui.get_details_data().entity_id;
        if entity_id.is_empty() {
            return;
        }

        match key.as_str() {
            "library_root" => begin_media_browse(&ui, entity_id, "{}", ""),
            "library_back" => {
                let mut path = model_strings(&ui.get_media_browse_path());
                let mut titles = model_strings(&ui.get_media_browse_titles());
                normalize_browse_stack(&mut path, &mut titles, ui.get_german());
                if path.len() <= 1 {
                    return;
                }
                path.pop();
                titles.pop();
                let argument = path.last().cloned().unwrap_or_else(|| "{}".to_owned());
                let title = titles.last().cloned().unwrap_or_default();
                begin_media_browse_with_stack(&ui, entity_id, &argument, &title, path, titles);
            }
            "media_browse" => {
                let Some(argument) = normalize_browse_argument(argument.as_str()) else {
                    fail_media_query(&ui);
                    ui.set_entity_error(
                        localized(
                            ui.get_german(),
                            "Invalid media location",
                            "Ungültiger Medienpfad",
                        )
                        .into(),
                    );
                    return;
                };
                begin_media_browse(&ui, entity_id, &argument, title.as_str());
            }
            "media_search" => {
                let argument = add_browse_context(
                    &normalize_search_argument(argument.as_str()),
                    &model_strings(&ui.get_media_browse_path()),
                );
                let query_title = if title.is_empty() {
                    serde_json::from_str::<Value>(&argument)
                        .ok()
                        .and_then(|value| {
                            value
                                .get("search_query")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        })
                        .map_or_else(
                            || {
                                localized(ui.get_german(), "Search results", "Suchergebnisse")
                                    .to_owned()
                            },
                            |query| {
                                format!(
                                    "{}: {query}",
                                    localized(ui.get_german(), "Search", "Suche")
                                )
                            },
                        )
                } else {
                    title.to_string()
                };
                begin_media_query(
                    &ui,
                    entity_id,
                    "media_search",
                    &argument,
                    &query_title,
                    model_strings(&ui.get_media_browse_path()),
                    model_strings(&ui.get_media_browse_titles()),
                );
            }
            _ => {}
        }
    });
}

/// Clear only the media query's in-flight flag; the caller owns the visible error text.
pub(crate) fn fail_media_query(ui: &MainWindow) {
    ui.set_media_query_busy(false);
}

/// Invalidate replies whenever the selected details entity changes or closes.
pub(crate) fn invalidate_media_query(ui: &MainWindow) {
    ui.set_media_query_generation(ui.get_media_query_generation().saturating_add(1));
    ui.set_media_query_busy(false);
}

/// Apply a query error only while it still belongs to the visible request.
pub(crate) fn media_query_error(ui: &MainWindow, entity_id: &str, generation: i32, message: &str) {
    if ui.get_details_data().entity_id != entity_id
        || ui.get_media_query_generation() != generation
        || !ui.get_media_query_busy()
    {
        return;
    }
    ui.set_media_query_busy(false);
    ui.set_entity_error(message.chars().take(200).collect::<String>().into());
}

fn begin_media_browse(ui: &MainWindow, entity_id: SharedString, argument: &str, title: &str) {
    let is_root = browse_argument_is_root(argument);
    let mut path = if is_root {
        vec!["{}".to_owned()]
    } else {
        model_strings(&ui.get_media_browse_path())
    };
    let mut titles = if is_root {
        vec![localized(ui.get_german(), "Library", "Mediathek").to_owned()]
    } else {
        model_strings(&ui.get_media_browse_titles())
    };
    normalize_browse_stack(&mut path, &mut titles, ui.get_german());

    if is_root {
        let title = titles.last().cloned().unwrap_or_default();
        begin_media_browse_with_stack(ui, entity_id, "{}", &title, path, titles);
        return;
    }

    if path.len() >= MAX_MEDIA_BROWSE_DEPTH {
        fail_media_query(ui);
        ui.set_entity_error(
            localized(
                ui.get_german(),
                "Maximum library depth reached",
                "Maximale Mediathek-Tiefe erreicht",
            )
            .into(),
        );
        return;
    }

    path.push(argument.to_owned());
    titles.push(bounded_title(title, argument));
    let current_title = titles.last().cloned().unwrap_or_default();
    begin_media_browse_with_stack(ui, entity_id, argument, &current_title, path, titles);
}

fn begin_media_browse_with_stack(
    ui: &MainWindow,
    entity_id: SharedString,
    argument: &str,
    title: &str,
    path: Vec<String>,
    titles: Vec<String>,
) {
    begin_media_query(ui, entity_id, "media_browse", argument, title, path, titles);
}

fn begin_media_query(
    ui: &MainWindow,
    entity_id: SharedString,
    key: &str,
    argument: &str,
    title: &str,
    path: Vec<String>,
    titles: Vec<String>,
) {
    let generation = ui.get_media_query_generation().saturating_add(1);
    ui.set_media_query_generation(generation);
    ui.set_media_page(0);
    ui.set_media_section("library".into());
    ui.set_media_query_title(title.into());
    ui.set_media_browse_path(strings(path));
    ui.set_media_browse_titles(strings(titles));
    ui.set_entity_error("".into());
    ui.set_entity_results(ModelRc::default());
    ui.set_entity_result_message("".into());
    ui.set_showing_results(true);
    ui.set_media_query_busy(true);
    ui.invoke_media_query(
        entity_id,
        format!("entity:{key}").into(),
        argument.into(),
        generation,
    );
}

fn model_strings(values: &ModelRc<SharedString>) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

fn normalize_browse_stack(path: &mut Vec<String>, titles: &mut Vec<String>, german: bool) {
    if path.first().is_none_or(|root| root != "{}") {
        path.clear();
        path.push("{}".to_owned());
    }
    path.truncate(MAX_MEDIA_BROWSE_DEPTH);
    titles.truncate(path.len());
    if titles.is_empty() {
        titles.push(localized(german, "Library", "Mediathek").to_owned());
    }
    while titles.len() < path.len() {
        titles.push(String::new());
    }
}

fn normalize_browse_argument(argument: &str) -> Option<String> {
    let value: Value = serde_json::from_str(argument).ok()?;
    let object = value.as_object()?;
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "media_content_id" | "media_content_type"))
    {
        return None;
    }
    let id = object.get("media_content_id").and_then(Value::as_str);
    let kind = object.get("media_content_type").and_then(Value::as_str);
    if id.is_some() != kind.is_some()
        || id.is_some_and(|value| value.chars().count() > 255)
        || kind.is_some_and(|value| value.chars().count() > 255)
    {
        return None;
    }
    let id_present = id.is_some_and(|value| !value.is_empty());
    let kind_present = kind.is_some_and(|value| !value.is_empty());
    if id_present != kind_present {
        return None;
    }
    Some(if id_present {
        value.to_string()
    } else {
        "{}".to_owned()
    })
}

fn browse_argument_is_root(argument: &str) -> bool {
    serde_json::from_str::<Value>(argument)
        .ok()
        .and_then(|value| value.as_object().map(Map::is_empty))
        .unwrap_or(false)
}

fn bounded_title(title: &str, argument: &str) -> String {
    if title.is_empty() {
        serde_json::from_str::<Value>(argument)
            .ok()
            .and_then(|value| {
                value
                    .get("media_content_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .map(|id| id.chars().take(255).collect())
            .unwrap_or_default()
    } else {
        title.chars().take(255).collect()
    }
}

fn add_browse_context(argument: &str, path: &[String]) -> String {
    let Ok(mut value) = serde_json::from_str::<Value>(argument) else {
        return argument.to_owned();
    };
    let Some(query) = value.as_object_mut() else {
        return argument.to_owned();
    };
    if query.contains_key("media_content_id") || query.contains_key("media_content_type") {
        return argument.to_owned();
    }
    let Some(current) = path
        .last()
        .and_then(|argument| serde_json::from_str::<Value>(argument).ok())
    else {
        return argument.to_owned();
    };
    let Some(current) = current.as_object() else {
        return argument.to_owned();
    };
    if let (Some(id), Some(kind)) = (
        current.get("media_content_id"),
        current.get("media_content_type"),
    ) {
        query.insert("media_content_id".to_owned(), id.clone());
        query.insert("media_content_type".to_owned(), kind.clone());
        value.to_string()
    } else {
        argument.to_owned()
    }
}

fn normalize_search_argument(argument: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(argument) {
        if value.is_object() {
            return value.to_string();
        }
        if let Some(query) = value.as_str() {
            return serde_json::json!({ "search_query": query }).to_string();
        }
    }
    serde_json::json!({ "search_query": argument }).to_string()
}

const fn localized(german: bool, english: &'static str, deutsch: &'static str) -> &'static str {
    if german {
        return deutsch;
    }
    english
}

/// Render bounded, human-readable responses from HA queries on either frontend.
pub(crate) fn response(ui: &MainWindow, value: &Value) {
    response_rows_into_ui(ui, value, false);
}

/// Apply a query result only while it still belongs to the visible request.
pub(crate) fn media_query_response(
    ui: &MainWindow,
    entity_id: &str,
    generation: i32,
    value: &Value,
) {
    if ui.get_details_data().entity_id != entity_id
        || ui.get_media_query_generation() != generation
        || !ui.get_media_query_busy()
    {
        return;
    }
    ui.set_media_query_busy(false);
    response_rows_into_ui(ui, value, true);
}

fn response_rows_into_ui(ui: &MainWindow, value: &Value, media_query: bool) {
    let value = value.get("response").unwrap_or(value);
    let mut rows = Vec::new();
    if media_query {
        if let Some(children) = value.get("children").and_then(Value::as_array) {
            if let Some(title) = value.get("title").and_then(Value::as_str) {
                ui.set_media_query_title(title.chars().take(255).collect::<String>().into());
            }
            for child in children {
                response_rows(child, "", &mut rows, 0);
                if rows.len() > MAX_RESPONSE_ROWS {
                    break;
                }
            }
        } else {
            response_rows(value, "", &mut rows, 0);
        }
    } else {
        response_rows(value, "", &mut rows, 0);
    }
    let truncated = rows.len() > MAX_RESPONSE_ROWS;
    rows.truncate(MAX_RESPONSE_ROWS);
    for row in &mut rows {
        if row.action == "media_play_item" && !ui.get_media_can_play() {
            row.action = SharedString::default();
        }
        if row.secondary_action == "media_play_item" && !ui.get_media_can_play() {
            row.secondary_action = SharedString::default();
        }
    }
    let domain = ui.get_entity_presentation().domain;
    let (history, caption) = history_projection(&rows, domain.as_str());
    ui.set_history_points(ModelRc::new(VecModel::from(history)));
    ui.set_history_caption(caption.into());
    ui.set_entity_error("".into());
    ui.set_entity_result_message(
        if rows.is_empty() {
            if ui.get_german() {
                "Keine Ergebnisse"
            } else {
                "No results"
            }
        } else if truncated {
            if ui.get_german() {
                "Die ersten 200 Ergebnisse"
            } else {
                "First 200 results"
            }
        } else {
            ""
        }
        .into(),
    );
    ui.set_entity_results(ModelRc::new(VecModel::from(rows)));
    ui.set_showing_results(true);
}

fn history_projection(rows: &[ResultItem], domain: &str) -> (Vec<HistoryPoint>, String) {
    if domain == "binary_sensor" {
        let points = rows
            .iter()
            .rev()
            .take(48)
            .map(|row| HistoryPoint {
                fraction: if row.title == "on" { 1.0 } else { 0.08 },
                label: row.title.clone(),
            })
            .collect::<Vec<_>>();
        return (points, "State changes".to_owned());
    }
    if domain != "sensor" {
        return (Vec::new(), String::new());
    }
    let values = rows
        .iter()
        .filter_map(|row| {
            row.title
                .parse::<f32>()
                .ok()
                .filter(|value| value.is_finite())
        })
        .collect::<Vec<_>>();
    if values.is_empty() {
        return (Vec::new(), String::new());
    }
    let minimum = values.iter().copied().fold(f32::INFINITY, f32::min);
    let maximum = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let span = (maximum - minimum).max(f32::EPSILON);
    let points = values
        .iter()
        .rev()
        .take(48)
        .map(|value| HistoryPoint {
            fraction: if (maximum - minimum).abs() <= f32::EPSILON {
                0.5
            } else {
                (*value - minimum) / span
            },
            label: value.to_string().into(),
        })
        .collect::<Vec<_>>();
    (points, format!("{minimum:.1}–{maximum:.1}"))
}

/// Selects one missing thumbnail from the current six-row library page.
///
/// Marking the row before returning prevents the UI timer from queuing it repeatedly while a
/// request is in flight. A failed request stays marked until the user changes pages.
pub(crate) fn next_media_thumbnail(ui: &MainWindow) -> Option<(usize, String)> {
    const PAGE_SIZE: usize = 6;
    if !ui.get_details_open() || ui.get_media_section() != "library" || ui.get_media_query_busy() {
        return None;
    }
    let page = usize::try_from(ui.get_media_page()).unwrap_or(0);
    let start = page.saturating_mul(PAGE_SIZE);
    let results = ui.get_entity_results();
    let mut rows = results.iter().collect::<Vec<_>>();
    let end = start.saturating_add(PAGE_SIZE).min(rows.len());
    let mut changed = false;
    let mut candidate = None;

    for (index, row) in rows.iter_mut().enumerate() {
        let current_page = index >= start && index < end;
        if !current_page {
            if row.thumbnail.size().width > 0 {
                row.thumbnail = slint::Image::default();
                changed = true;
            }
            if row.thumbnail_requested {
                row.thumbnail_requested = false;
                changed = true;
            }
            continue;
        }
        if candidate.is_none()
            && !row.thumbnail_url.is_empty()
            && row.thumbnail.size().width == 0
            && !row.thumbnail_requested
        {
            row.thumbnail_requested = true;
            candidate = Some((index, row.thumbnail_url.to_string()));
            changed = true;
        }
    }

    if changed {
        ui.set_entity_results(ModelRc::new(VecModel::from(rows)));
    }
    candidate
}

/// Applies a thumbnail only while its row is visible and still names the fetched URL.
pub(crate) fn apply_media_thumbnail(
    ui: &MainWindow,
    index: usize,
    url: &str,
    image: slint::Image,
) -> bool {
    const PAGE_SIZE: usize = 6;
    if !ui.get_details_open() || ui.get_media_section() != "library" {
        return false;
    }
    let page = usize::try_from(ui.get_media_page()).unwrap_or(0);
    let start = page.saturating_mul(PAGE_SIZE);
    if index < start || index >= start.saturating_add(PAGE_SIZE) {
        return false;
    }

    let results = ui.get_entity_results();
    let Some(mut row) = results.row_data(index) else {
        return false;
    };
    if row.thumbnail_url != url || !row.thumbnail_requested {
        return false;
    }
    row.thumbnail = image;

    let mut rows = results.iter().collect::<Vec<_>>();
    let Some(target) = rows.get_mut(index) else {
        return false;
    };
    *target = row;
    ui.set_entity_results(ModelRc::new(VecModel::from(rows)));
    true
}

#[allow(clippy::too_many_lines, clippy::cast_possible_truncation)] // Bounded recursive projection of HA response variants and timestamps.
fn response_rows(value: &Value, label: &str, rows: &mut Vec<ResultItem>, depth: usize) {
    if rows.len() > MAX_RESPONSE_ROWS || depth > 8 {
        return;
    }
    if let Some(text) = value.get("text").and_then(Value::as_str) {
        push_text_rows(text, label, rows);
        return;
    }
    if let Some(children) = value.get("children").and_then(Value::as_array) {
        if let Some(title) = value.get("title").and_then(Value::as_str) {
            rows.push(ResultItem {
                title: title.into(),
                ..Default::default()
            });
        }
        for child in children {
            response_rows(child, "", rows, depth + 1);
            if rows.len() > MAX_RESPONSE_ROWS {
                break;
            }
        }
        return;
    }
    if let Some(state) = value.get("s").and_then(Value::as_str) {
        let timestamp = value
            .get("lu")
            .or_else(|| value.get("lc"))
            .and_then(Value::as_f64)
            .map(|value| njorun_app_core::presentation::unix_timestamp(value as i64))
            .unwrap_or_default();
        rows.push(ResultItem {
            title: state.into(),
            subtitle: timestamp.into(),
            ..Default::default()
        });
        return;
    }
    if let Some(id) = value.get("media_content_id").and_then(Value::as_str) {
        let media_type = value
            .get("media_content_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        let title = value.get("title").and_then(Value::as_str).unwrap_or(id);
        let valid_pair = [id, media_type].iter().all(|text| {
            !text.trim().is_empty()
                && text.chars().count() <= 255
                && !text.chars().any(char::is_control)
        });
        let argument =
            serde_json::json!({"media_content_id":id,"media_content_type":media_type}).to_string();
        let expand = valid_pair && value.get("can_expand").and_then(Value::as_bool) == Some(true);
        let play = valid_pair && value.get("can_play").and_then(Value::as_bool) == Some(true);
        rows.push(ResultItem {
            title: title.chars().take(255).collect::<String>().into(),
            subtitle: media_type
                .chars()
                .take(255)
                .collect::<String>()
                .replace('_', " ")
                .into(),
            action: if expand {
                "media_browse"
            } else if play {
                "media_play_item"
            } else {
                ""
            }
            .into(),
            argument: argument.clone().into(),
            secondary_action: if expand && play {
                "media_play_item"
            } else {
                ""
            }
            .into(),
            secondary_argument: argument.into(),
            thumbnail_url: bounded_thumbnail_url(value),
            thumbnail: slint::Image::default(),
            thumbnail_requested: false,
        });
        return;
    }
    match value {
        Value::Array(items) => {
            if items.first().is_some_and(|item| item.get("s").is_some()) {
                for item in items.iter().rev() {
                    response_rows(item, label, rows, depth + 1);
                    if rows.len() > MAX_RESPONSE_ROWS {
                        break;
                    }
                }
            } else {
                for item in items {
                    response_rows(item, label, rows, depth + 1);
                    if rows.len() > MAX_RESPONSE_ROWS {
                        break;
                    }
                }
            }
        }
        Value::Object(object) => {
            // Calendar, to-do, forecasts and conversation responses have a concise title and scalar fields.
            let title = ["summary", "title", "name", "datetime", "text"]
                .iter()
                .find_map(|key| object.get(*key).and_then(Value::as_str));
            if let Some(title) = title {
                let subtitle = object
                    .iter()
                    .filter(|(key, v)| {
                        !matches!(key.as_str(), "summary" | "title" | "name" | "text")
                            && (!v.is_object()
                                || v.get("dateTime").is_some()
                                || v.get("date").is_some())
                            && !v.is_array()
                            && !v.is_null()
                    })
                    .map(|(key, v)| {
                        let value = v.get("dateTime").or_else(|| v.get("date")).unwrap_or(v);
                        format!("{}: {}", key.replace('_', " "), value_text(value))
                    })
                    .collect::<Vec<_>>()
                    .join(" · ");
                rows.push(ResultItem {
                    title: title.chars().take(500).collect::<String>().into(),
                    subtitle: subtitle.chars().take(1000).collect::<String>().into(),
                    ..Default::default()
                });
            } else {
                for (key, value) in object {
                    response_rows(value, &key.replace('_', " "), rows, depth + 1);
                    if rows.len() > MAX_RESPONSE_ROWS {
                        break;
                    }
                }
            }
        }
        Value::String(text) => push_text_rows(text, label, rows),
        Value::Null => {}
        scalar => rows.push(ResultItem {
            title: label.into(),
            subtitle: value_text(scalar)
                .chars()
                .take(1000)
                .collect::<String>()
                .into(),
            ..Default::default()
        }),
    }
}

fn bounded_thumbnail_url(value: &Value) -> SharedString {
    value
        .get("thumbnail")
        .and_then(Value::as_str)
        .filter(|url| {
            !url.is_empty() && url.chars().count() <= 2_048 && !url.chars().any(char::is_control)
        })
        .unwrap_or_default()
        .into()
}

fn push_text_rows(text: &str, label: &str, rows: &mut Vec<ResultItem>) {
    let mut characters = text.chars().peekable();
    let mut first = true;
    while characters.peek().is_some() && rows.len() < MAX_RESPONSE_ROWS + 1 {
        rows.push(ResultItem {
            title: if first {
                label.into()
            } else {
                SharedString::default()
            },
            subtitle: characters.by_ref().take(800).collect::<String>().into(),
            ..Default::default()
        });
        first = false;
    }
}
