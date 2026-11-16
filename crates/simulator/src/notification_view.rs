//! Shared notification presentation for the native and embedded Slint frontends.

use super::generated::{MainWindow, NoticeItem};
use njorun_app_core::notifications::{Entry, Notice, NotificationCenter, Origin, Severity};
use slint::{Model, ModelRc, VecModel};

pub(super) fn origin(value: &str) -> Option<Origin> {
    match value {
        "ha" => Some(Origin::HomeAssistant),
        "system" => Some(Origin::System),
        _ => None,
    }
}

pub(super) fn read(center: &mut NotificationCenter, source: &str, id: &str) -> bool {
    origin(source).is_some_and(|origin| center.acknowledge(origin, id))
}

pub(super) fn remove(center: &mut NotificationCenter, source: &str, id: &str) -> bool {
    origin(source).is_some_and(|origin| {
        (origin == Origin::HomeAssistant || matches!(id, "command" | "action"))
            && center.clear(origin, id)
    })
}

fn bounded(text: &str, maximum: usize) -> String {
    let mut result = String::new();
    for character in text.chars().filter(|c| !c.is_control() || *c == '\n') {
        if result.len() + character.len_utf8() > maximum {
            break;
        }
        result.push(character);
    }
    if result.trim().is_empty() {
        "—".into()
    } else {
        result
    }
}

pub(super) fn publish_system(
    center: &mut NotificationCenter,
    id: &str,
    title: &str,
    message: &str,
    severity: Severity,
    timeout_s: u32,
    now_ms: u64,
) {
    let notice = Notice {
        id: id.into(),
        title: title.into(),
        message: bounded(message, 1024),
        severity,
        timeout_s,
    };
    // Four stable local IDs reserve space for connection, selection, command and action failures.
    let result = center.publish(Origin::System, notice, now_ms);
    debug_assert!(result.is_ok(), "bounded local notification must fit");
}

pub(super) fn sync_conditions(
    center: &mut NotificationCenter,
    ui: &MainWindow,
    german: bool,
    omitted_entities: usize,
    disconnected: Option<&str>,
    now_ms: u64,
) {
    if disconnected.is_some() || !ui.get_connection_ready() || ui.get_management_degraded() {
        let message =
            disconnected.map_or_else(|| ui.get_connection_text().to_string(), str::to_owned);
        publish_system(
            center,
            "connection",
            if german { "Verbindung" } else { "Connection" },
            &message,
            Severity::Warning,
            0,
            now_ms,
        );
    } else {
        center.clear(Origin::System, "connection");
    }
    if omitted_entities > 0 {
        let message = if german {
            format!(
                "{omitted_entities} Entitäten nicht angezeigt. Auswahl in Home Assistant eingrenzen."
            )
        } else {
            format!(
                "{omitted_entities} entities not shown. Refine the selection in Home Assistant."
            )
        };
        publish_system(
            center,
            "selection",
            if german {
                "Auswahl zu groß"
            } else {
                "Selection too large"
            },
            &message,
            Severity::Warning,
            0,
            now_ms,
        );
    } else {
        center.clear(Origin::System, "selection");
    }
}

fn item(entry: &Entry) -> NoticeItem {
    NoticeItem {
        id: entry.notice.id.as_str().into(),
        origin: if entry.origin == Origin::HomeAssistant {
            "ha"
        } else {
            "system"
        }
        .into(),
        title: entry.notice.title.as_str().into(),
        message: entry.notice.message.as_str().into(),
        severity: match entry.notice.severity {
            Severity::Info => "info",
            Severity::Success => "success",
            Severity::Warning => "warning",
            Severity::Error => "error",
            Severity::Alarm => "alarm",
        }
        .into(),
        acknowledged: entry.acknowledged,
    }
}

pub(super) fn render(ui: &MainWindow, center: &NotificationCenter) {
    ui.set_notifications_managed(true);
    let mut entries: Vec<_> = center.entries().iter().enumerate().collect();
    entries.sort_by_key(|(index, entry)| {
        (
            std::cmp::Reverse(entry.notice.severity),
            std::cmp::Reverse(*index),
        )
    });
    let rows: Vec<_> = entries.into_iter().map(|(_, entry)| item(entry)).collect();
    // Preserve a touched row across clock ticks and unrelated updates.
    let current = ui.get_notices();
    if let Some(model) = current
        .as_any()
        .downcast_ref::<VecModel<NoticeItem>>()
        .filter(|model| {
            model.row_count() == rows.len()
                && rows.iter().enumerate().all(|(i, row)| {
                    model
                        .row_data(i)
                        .is_some_and(|old| old.origin == row.origin && old.id == row.id)
                })
        })
    {
        for (i, row) in rows.into_iter().enumerate() {
            if model.row_data(i).as_ref() != Some(&row) {
                model.set_row_data(i, row);
            }
        }
    } else {
        ui.set_notices(ModelRc::new(VecModel::from(rows)));
    }
    ui.set_has_notice_preview(center.next().is_some());
    ui.set_notice_preview(center.next().map(item).unwrap_or_default());
}
