//! Bounded notification storage and validation for live Home Assistant messages.

pub mod audio;
pub mod delivery;

use std::collections::VecDeque;
use std::fmt::{Display, Formatter};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::live::{MAX_COMMAND_ID_BYTES, REMEMBERED_COMMANDS, Reason, Refusal};

/// Maximum number of notifications retained by one center.
pub const MAX_NOTIFICATIONS: usize = 16;
/// Maximum number of Home Assistant notifications, reserving four slots for local notices.
pub const MAX_HOME_ASSISTANT_NOTIFICATIONS: usize = 12;
/// Maximum UTF-8 byte length of a notification ID.
pub const MAX_NOTICE_ID_BYTES: usize = 64;
/// Maximum UTF-8 byte length of a notification title.
pub const MAX_NOTICE_TITLE_BYTES: usize = 128;
/// Maximum UTF-8 byte length of a notification message.
pub const MAX_NOTICE_MESSAGE_BYTES: usize = 1024;
/// Maximum notice lifetime in seconds.
pub const MAX_NOTICE_TIMEOUT_S: u32 = 86_400;

/// Notification severity, from lowest to highest priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Informational content.
    Info,
    /// A successful action or outcome.
    Success,
    /// A condition that needs attention.
    Warning,
    /// A serious failure or urgent condition.
    Error,
    /// An alarm requiring immediate attention.
    Alarm,
}

/// Source of a notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Created by the tablet or its local services.
    System,
    /// Sent by the paired Home Assistant integration.
    HomeAssistant,
}

/// Validated content and timeout requested for a notification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notice {
    /// Stable identifier within the notification origin.
    pub id: String,
    /// Short heading shown to the user.
    pub title: String,
    /// Notification body. Line feeds are permitted; other control characters are not.
    pub message: String,
    /// Importance and presentation priority.
    pub severity: Severity,
    /// Lifetime in seconds; zero means the notification stays until cleared.
    pub timeout_s: u32,
}

impl Notice {
    /// Checks the protocol bounds and text constraints of this notice.
    ///
    /// # Errors
    /// Returns the invalid field when content or timeout violates protocol bounds.
    pub fn validate(&self) -> Result<(), NoticeError> {
        if !valid_notice_id(&self.id) {
            return Err(NoticeError::InvalidId);
        }
        if self.title.len() > MAX_NOTICE_TITLE_BYTES
            || self.title.trim().is_empty()
            || self.title.chars().any(char::is_control)
        {
            return Err(NoticeError::InvalidTitle);
        }
        if self.message.len() > MAX_NOTICE_MESSAGE_BYTES
            || self.message.trim().is_empty()
            || self
                .message
                .chars()
                .any(|character| character.is_control() && character != '\n')
        {
            return Err(NoticeError::InvalidMessage);
        }
        if self.timeout_s > MAX_NOTICE_TIMEOUT_S
            || (matches!(self.severity, Severity::Error | Severity::Alarm) && self.timeout_s != 0)
        {
            return Err(NoticeError::InvalidTimeout);
        }
        Ok(())
    }
}

/// Why a notice failed validation or could not be stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeError {
    /// ID is empty, too long, or contains a character outside the allowed ASCII set.
    InvalidId,
    /// Title is blank, too long, or contains a control character.
    InvalidTitle,
    /// Message is blank, too long, or contains a disallowed control character.
    InvalidMessage,
    /// Timeout exceeds the limit or is nonzero for an error or alarm.
    InvalidTimeout,
    /// The total notification capacity has been reached.
    Capacity,
    /// The Home Assistant notification quota has been reached.
    HomeAssistantCapacity,
}

impl Display for NoticeError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidId => "invalid notification ID",
            Self::InvalidTitle => "invalid notification title",
            Self::InvalidMessage => "invalid notification message",
            Self::InvalidTimeout => "invalid notification timeout",
            Self::Capacity => "notification capacity reached",
            Self::HomeAssistantCapacity => "Home Assistant notification capacity reached",
        })
    }
}

impl std::error::Error for NoticeError {}

/// A retained notification and its read state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Where the notification came from.
    pub origin: Origin,
    /// The retained notification content.
    pub notice: Notice,
    /// Whether the notification has been acknowledged by the user.
    pub acknowledged: bool,
    deadline_ms: Option<u64>,
}

/// A bounded, in-memory set of local and Home Assistant notifications.
#[derive(Clone, Debug, Default)]
pub struct NotificationCenter {
    entries: Vec<Entry>,
}

impl NotificationCenter {
    /// Creates an empty notification center.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or updates a notice. An identical repeat leaves its deadline and read state alone.
    /// A changed notice with the same `(origin, id)` is reopened and moved to the newest position.
    ///
    /// Returns `true` when the stored set changed and `false` for an identical repeat.
    ///
    /// # Errors
    /// Returns a validation error or a capacity error without changing retained notices.
    pub fn publish(
        &mut self,
        origin: Origin,
        notice: Notice,
        now_ms: u64,
    ) -> Result<bool, NoticeError> {
        notice.validate()?;
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.origin == origin && entry.notice.id == notice.id)
        {
            if self.entries[index].notice == notice {
                return Ok(false);
            }
            let mut entry = self.entries.remove(index);
            entry.notice = notice;
            entry.acknowledged = false;
            entry.deadline_ms = deadline(now_ms, entry.notice.timeout_s);
            self.entries.push(entry);
            return Ok(true);
        }

        if self.entries.len() >= MAX_NOTIFICATIONS {
            return Err(NoticeError::Capacity);
        }
        if origin == Origin::HomeAssistant
            && self
                .entries
                .iter()
                .filter(|entry| entry.origin == Origin::HomeAssistant)
                .count()
                >= MAX_HOME_ASSISTANT_NOTIFICATIONS
        {
            return Err(NoticeError::HomeAssistantCapacity);
        }

        self.entries.push(Entry {
            origin,
            deadline_ms: deadline(now_ms, notice.timeout_s),
            notice,
            acknowledged: false,
        });
        Ok(true)
    }

    /// Removes the notice with this origin and ID. Returns whether an entry was removed.
    pub fn clear(&mut self, origin: Origin, id: &str) -> bool {
        let old_len = self.entries.len();
        self.entries
            .retain(|entry| !(entry.origin == origin && entry.notice.id == id));
        self.entries.len() != old_len
    }

    /// Marks the matching notice as read and retains it. Returns whether the entry exists.
    pub fn acknowledge(&mut self, origin: Origin, id: &str) -> bool {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.origin == origin && entry.notice.id == id)
        {
            entry.acknowledged = true;
            true
        } else {
            false
        }
    }

    /// Removes notices whose deadline is at or before `now_ms`.
    /// Returns whether any entry expired.
    pub fn expire(&mut self, now_ms: u64) -> bool {
        let old_len = self.entries.len();
        self.entries.retain(|entry| {
            entry
                .deadline_ms
                .is_none_or(|deadline_ms| now_ms < deadline_ms)
        });
        self.entries.len() != old_len
    }

    /// Returns the retained entries in insertion/update order.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Returns the highest-priority unread entry, choosing the newest when priorities tie.
    #[must_use]
    pub fn next(&self) -> Option<&Entry> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| !entry.acknowledged)
            .max_by_key(|(index, entry)| (entry.notice.severity, *index))
            .map(|(_, entry)| entry)
    }

    /// Number of currently retained entries.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the center has no retained entries.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn deadline(now_ms: u64, timeout_s: u32) -> Option<u64> {
    (timeout_s != 0).then(|| now_ms.saturating_add(u64::from(timeout_s) * 1000))
}

fn valid_notice_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_NOTICE_ID_BYTES
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b':' | b'-'))
}

/// Supported notification operations from Home Assistant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "operation", content = "value", rename_all = "snake_case")]
pub enum NotificationOperation {
    /// Show or update a notice.
    Notify(Notice),
    /// Remove the notice with this ID from Home Assistant origin.
    Dismiss { id: String },
}

/// A notification command that passed envelope, capability, duplicate, and expiry checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationCommand {
    /// Command identifier from the management envelope.
    pub command_id: String,
    /// Notification action to apply.
    pub operation: NotificationOperation,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNotificationCommand {
    #[serde(rename = "type")]
    kind: String,
    command_id: String,
    name: String,
    value: Value,
    expires_at: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDismiss {
    id: String,
}

fn valid_command_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_COMMAND_ID_BYTES && !id.chars().any(char::is_control)
}

fn parse_notification_command(
    message: &Value,
) -> Result<(String, NotificationOperation, u64), Refusal> {
    let command_id = message["command_id"]
        .as_str()
        .filter(|id| valid_command_id(id))
        .map(str::to_owned);
    let refuse = |reason| Refusal {
        command_id: command_id.clone(),
        reason,
    };
    if command_id.is_none() || message["type"] != "command" {
        return Err(refuse(Reason::Invalid));
    }
    let raw: RawNotificationCommand =
        serde_json::from_value(message.clone()).map_err(|_| refuse(Reason::Invalid))?;
    debug_assert_eq!(raw.kind, "command");
    let operation = match raw.name.as_str() {
        "notify" => {
            let notice: Notice =
                serde_json::from_value(raw.value).map_err(|_| refuse(Reason::Invalid))?;
            notice.validate().map_err(|_| refuse(Reason::Invalid))?;
            NotificationOperation::Notify(notice)
        }
        "dismiss_notification" => {
            let dismissal: RawDismiss =
                serde_json::from_value(raw.value).map_err(|_| refuse(Reason::Invalid))?;
            if !valid_notice_id(&dismissal.id) {
                return Err(refuse(Reason::Invalid));
            }
            NotificationOperation::Dismiss { id: dismissal.id }
        }
        _ => return Err(refuse(Reason::Unsupported)),
    };
    Ok((raw.command_id, operation, raw.expires_at))
}

/// Per-session validation for notification commands.
#[derive(Debug, Default)]
pub struct NotificationGate {
    seen: VecDeque<String>,
}

impl NotificationGate {
    /// Creates an empty gate for a new management session.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Checks a decrypted notification command. `now_unix` is Unix time in seconds and
    /// `offered` contains the capabilities negotiated for the session.
    ///
    /// As with the live-command gate, valid command IDs are remembered even if the command has
    /// expired or the session did not offer the capability.
    ///
    /// # Errors
    /// Refuses malformed, duplicate, expired or unsupported commands.
    pub fn accept(
        &mut self,
        message: &Value,
        now_unix: u64,
        offered: &[&str],
    ) -> Result<NotificationCommand, Refusal> {
        let (command_id, operation, expires_at) = parse_notification_command(message)?;
        if self.seen.contains(&command_id) {
            return Err(Refusal {
                command_id: Some(command_id),
                reason: Reason::Duplicate,
            });
        }
        if self.seen.len() == REMEMBERED_COMMANDS {
            self.seen.pop_front();
        }
        self.seen.push_back(command_id.clone());
        if !offered.contains(&"notifications") {
            return Err(Refusal {
                command_id: Some(command_id),
                reason: Reason::Unsupported,
            });
        }
        if expires_at <= now_unix {
            return Err(Refusal {
                command_id: Some(command_id),
                reason: Reason::Expired,
            });
        }
        Ok(NotificationCommand {
            command_id,
            operation,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{
        MAX_HOME_ASSISTANT_NOTIFICATIONS, MAX_NOTICE_ID_BYTES, MAX_NOTICE_MESSAGE_BYTES,
        MAX_NOTICE_TITLE_BYTES, MAX_NOTIFICATIONS, Notice, NoticeError, NotificationCenter,
        NotificationGate, NotificationOperation, Origin, Severity,
    };
    use crate::live::Reason;

    const NOW: u64 = 10_000;

    fn notice(id: &str, severity: Severity, timeout_s: u32) -> Notice {
        Notice {
            id: id.into(),
            title: format!("Notice {id}"),
            message: "A message".into(),
            severity,
            timeout_s,
        }
    }

    fn command(id: &str, name: &str, value: Value, expires_at: u64) -> Value {
        let mut message = json!({"type": "command", "command_id": id, "name": name,
               "expires_at": expires_at});
        message["value"] = value;
        message
    }

    #[test]
    fn validates_unicode_and_text_constraints_by_utf8_bytes() {
        let mut valid = notice("a_1.test:ok-2", Severity::Info, 10);
        valid.title = "Météo".into();
        valid.message = "Zeile eins\nZeile zwei ☀".into();
        assert_eq!(valid.validate(), Ok(()));

        let mut bad = valid.clone();
        bad.id = "contains/slash".into();
        assert_eq!(bad.validate(), Err(NoticeError::InvalidId));
        bad.id = "a".repeat(MAX_NOTICE_ID_BYTES + 1);
        assert_eq!(bad.validate(), Err(NoticeError::InvalidId));

        bad = valid.clone();
        bad.title = "  \t".into();
        assert_eq!(bad.validate(), Err(NoticeError::InvalidTitle));
        bad.title = "é".repeat(MAX_NOTICE_TITLE_BYTES / 2 + 1);
        assert_eq!(bad.validate(), Err(NoticeError::InvalidTitle));
        bad.title = "line\nbreak".into();
        assert_eq!(bad.validate(), Err(NoticeError::InvalidTitle));

        bad = valid.clone();
        bad.message = "é".repeat(MAX_NOTICE_MESSAGE_BYTES / 2 + 1);
        assert_eq!(bad.validate(), Err(NoticeError::InvalidMessage));
        bad.message = "line\rbreak".into();
        assert_eq!(bad.validate(), Err(NoticeError::InvalidMessage));
        bad.message = " \n \t".into();
        assert_eq!(bad.validate(), Err(NoticeError::InvalidMessage));

        bad = valid;
        bad.timeout_s = 86_401;
        assert_eq!(bad.validate(), Err(NoticeError::InvalidTimeout));
        bad.severity = Severity::Error;
        bad.timeout_s = 1;
        assert_eq!(bad.validate(), Err(NoticeError::InvalidTimeout));
    }

    #[test]
    fn changed_notice_reopens_but_identical_repeat_does_not_reset_deadline_or_read_state() {
        let mut center = NotificationCenter::new();
        let original = notice("same", Severity::Warning, 3);
        assert_eq!(
            center.publish(Origin::System, original.clone(), NOW),
            Ok(true)
        );
        assert!(center.acknowledge(Origin::System, "same"));
        assert_eq!(
            center.publish(Origin::System, original.clone(), NOW + 1_000),
            Ok(false)
        );
        assert!(center.entries()[0].acknowledged);
        assert!(!center.expire(NOW + 2_999));
        assert!(center.expire(NOW + 3_000));
        assert!(center.is_empty());

        assert_eq!(center.publish(Origin::System, original, NOW), Ok(true));
        assert!(center.acknowledge(Origin::System, "same"));
        let mut changed = notice("same", Severity::Warning, 5);
        changed.message = "Updated body".into();
        assert_eq!(
            center.publish(Origin::System, changed, NOW + 1_000),
            Ok(true)
        );
        assert!(!center.entries()[0].acknowledged);
        assert!(!center.expire(NOW + 4_999));
        assert!(center.expire(NOW + 6_000));
    }

    #[test]
    fn next_uses_severity_then_newest_and_skips_acknowledged_entries() {
        let mut center = NotificationCenter::new();
        center
            .publish(Origin::System, notice("first", Severity::Warning, 0), NOW)
            .unwrap();
        center
            .publish(
                Origin::HomeAssistant,
                notice("error", Severity::Error, 0),
                NOW,
            )
            .unwrap();
        center
            .publish(Origin::System, notice("second", Severity::Warning, 0), NOW)
            .unwrap();
        assert_eq!(
            center.next().map(|entry| entry.notice.id.as_str()),
            Some("error")
        );
        center.acknowledge(Origin::HomeAssistant, "error");
        assert_eq!(
            center.next().map(|entry| entry.notice.id.as_str()),
            Some("second")
        );
        center.acknowledge(Origin::System, "second");
        assert_eq!(
            center.next().map(|entry| entry.notice.id.as_str()),
            Some("first")
        );
    }

    #[test]
    fn center_enforces_total_and_home_assistant_limits_without_eviction() {
        let mut center = NotificationCenter::new();
        for index in 0..MAX_HOME_ASSISTANT_NOTIFICATIONS {
            center
                .publish(
                    Origin::HomeAssistant,
                    notice(&format!("alarm-{index}"), Severity::Alarm, 0),
                    NOW,
                )
                .unwrap();
        }
        let before = center.entries().to_vec();
        assert_eq!(
            center.publish(
                Origin::HomeAssistant,
                notice("too-many-ha", Severity::Alarm, 0),
                NOW
            ),
            Err(NoticeError::HomeAssistantCapacity)
        );
        assert_eq!(center.entries(), before);

        for index in 0..4 {
            center
                .publish(
                    Origin::System,
                    notice(&format!("local-{index}"), Severity::Alarm, 0),
                    NOW,
                )
                .unwrap();
        }
        assert_eq!(center.len(), MAX_NOTIFICATIONS);
        assert_eq!(
            center.publish(Origin::System, notice("extra", Severity::Alarm, 0), NOW),
            Err(NoticeError::Capacity)
        );
        assert_eq!(center.entries().len(), MAX_NOTIFICATIONS);
    }

    #[test]
    fn gate_checks_capability_expiry_duplicates_and_malformed_payloads() {
        let notice_value = serde_json::to_value(notice("door", Severity::Warning, 0)).unwrap();
        let mut gate = NotificationGate::new();
        let accepted = gate
            .accept(
                &command("c1", "notify", notice_value.clone(), NOW + 5),
                NOW,
                &["notifications"],
            )
            .unwrap();
        assert_eq!(accepted.command_id, "c1");
        assert_eq!(
            accepted.operation,
            NotificationOperation::Notify(notice("door", Severity::Warning, 0))
        );

        assert_eq!(
            gate.accept(
                &command("c2", "notify", notice_value.clone(), NOW + 5),
                NOW,
                &[]
            )
            .unwrap_err()
            .reason,
            Reason::Unsupported
        );
        assert_eq!(
            gate.accept(
                &command("c2", "notify", notice_value.clone(), NOW + 5),
                NOW,
                &["notifications"]
            )
            .unwrap_err()
            .reason,
            Reason::Duplicate
        );
        assert_eq!(
            gate.accept(
                &command("c3", "dismiss_notification", json!({"id":"door"}), NOW),
                NOW,
                &["notifications"]
            )
            .unwrap_err()
            .reason,
            Reason::Expired
        );
        assert_eq!(
            gate.accept(
                &command("c3", "dismiss_notification", json!({"id":"door"}), NOW + 5),
                NOW,
                &["notifications"]
            )
            .unwrap_err()
            .reason,
            Reason::Duplicate
        );

        let malformed = command(
            "c4",
            "notify",
            json!({"id":"door", "title":"Title", "message":"Body", "severity":"warning", "timeout_s":0, "extra":true}),
            NOW + 5,
        );
        assert_eq!(
            gate.accept(&malformed, NOW, &["notifications"])
                .unwrap_err()
                .reason,
            Reason::Invalid
        );
        let no_expiry = command("c5", "notify", notice_value, NOW + 5);
        let no_capability = NotificationGate::new()
            .accept(&no_expiry, NOW, &["telemetry"])
            .unwrap_err();
        assert_eq!(no_capability.reason, Reason::Unsupported);
        assert_eq!(no_capability.command_id.as_deref(), Some("c5"));
    }
}
