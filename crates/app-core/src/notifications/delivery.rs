//! Shared admission and session lifecycle for notification commands.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{NotificationCenter, NotificationGate, NotificationOperation, Origin, Severity};
use crate::live::{Reason, Refusal, result_message};

const MAX_PENDING_NOTIFICATIONS: usize = 4;

/// One expiring delivery tied to its authenticated management session.
#[derive(Clone, Debug, Serialize)]
pub struct NotificationDelivery {
    /// Management command identifier.
    pub command_id: String,
    /// Operation to apply to the notification center.
    pub operation: NotificationOperation,
    /// Unix timestamp after which admission must be refused.
    pub expires_at: u64,
    /// Generation of the management session which admitted this delivery.
    pub session_generation: u32,
    /// Cancellation remains observable while this event waits in a UI channel.
    #[serde(skip)]
    pub active: Arc<AtomicBool>,
}

/// UI admission result, distinct from a human read receipt.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct NotificationReceipt {
    /// Management command identifier.
    pub command_id: String,
    /// Generation of the management session which admitted this delivery.
    pub session_generation: u32,
    /// Whether the bounded notification center accepted the operation.
    pub accepted: bool,
    /// Whether the delivery expired before it reached the center.
    pub expired: bool,
}

#[derive(Debug)]
struct PendingNotification {
    command_id: String,
    result_deadline: u64,
}

/// Per-management-session notification admission and result correlation.
#[derive(Debug)]
pub struct NotificationSession {
    generation: u32,
    active: Arc<AtomicBool>,
    gate: NotificationGate,
    pending: Vec<PendingNotification>,
}

impl Default for NotificationSession {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationSession {
    /// Creates a fresh session with its own command gate, lease, and generation.
    #[must_use]
    pub fn new() -> Self {
        static NEXT_GENERATION: AtomicU32 = AtomicU32::new(1);
        Self {
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
            active: Arc::new(AtomicBool::new(true)),
            gate: NotificationGate::new(),
            pending: Vec::with_capacity(MAX_PENDING_NOTIFICATIONS),
        }
    }

    /// Validates and reserves a notification command for delivery to the UI.
    ///
    /// At most four commands may await UI admission. A command which passes the gate while all
    /// four slots are occupied is remembered as a duplicate and refused as failed.
    /// `offered` contains the capabilities negotiated for this session.
    ///
    /// # Errors
    /// Returns the existing notification gate refusal, or `Failed` if all result slots are full.
    pub fn accept(
        &mut self,
        message: &Value,
        now_unix: u64,
        offered: &[&str],
    ) -> Result<NotificationDelivery, Refusal> {
        self.pending
            .retain(|pending| pending.result_deadline > now_unix);

        let command = self.gate.accept(message, now_unix, offered)?;
        let Some(expires_at) = message["expires_at"].as_u64() else {
            return Err(Refusal {
                command_id: Some(command.command_id),
                reason: Reason::Invalid,
            });
        };
        if self.pending.len() >= MAX_PENDING_NOTIFICATIONS {
            return Err(Refusal {
                command_id: Some(command.command_id),
                reason: Reason::Failed,
            });
        }

        self.pending.push(PendingNotification {
            command_id: command.command_id.clone(),
            result_deadline: expires_at.saturating_add(5),
        });
        Ok(NotificationDelivery {
            command_id: command.command_id,
            operation: command.operation,
            expires_at,
            session_generation: self.generation,
            active: Arc::clone(&self.active),
        })
    }

    /// Correlates one UI admission result with this session and its result window.
    #[must_use]
    pub fn take_result(&mut self, receipt: &NotificationReceipt, now_unix: u64) -> Option<Value> {
        if receipt.session_generation != self.generation {
            return None;
        }
        let index = self
            .pending
            .iter()
            .position(|pending| pending.command_id == receipt.command_id)?;
        let pending = self.pending.remove(index);
        if now_unix >= pending.result_deadline {
            return None;
        }
        let outcome = if receipt.expired {
            Err(Reason::Expired)
        } else if receipt.accepted {
            Ok(())
        } else {
            Err(Reason::Failed)
        };
        Some(result_message(&receipt.command_id, outcome))
    }
}

impl Drop for NotificationSession {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

/// Result of admitting a delivery to the shared notification center.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Admission {
    /// Receipt to return to the management session.
    pub receipt: NotificationReceipt,
    /// Whether an accepted new or changed alarm should wake the display.
    pub wake_display: bool,
}

/// Applies a delivery to a notification center using firmware and simulator semantics.
///
/// An inactive session lease discards the delivery without a receipt. Active deliveries always
/// expire old entries first; an expired command returns an explicit negative receipt.
#[must_use]
pub fn admit(
    center: &mut NotificationCenter,
    delivery: NotificationDelivery,
    now_unix: u64,
    now_ms: u64,
) -> Option<Admission> {
    if !delivery.active.load(Ordering::Acquire) {
        return None;
    }

    center.expire(now_ms);
    let expired = now_unix >= delivery.expires_at;
    let mut wake_display = false;
    let accepted = if expired {
        false
    } else {
        match delivery.operation {
            NotificationOperation::Notify(notice) => {
                let is_alarm = notice.severity == Severity::Alarm;
                center
                    .publish(Origin::HomeAssistant, notice, now_ms)
                    .is_ok_and(|changed| {
                        wake_display = is_alarm && changed;
                        true
                    })
            }
            NotificationOperation::Dismiss { id } => {
                center.clear(Origin::HomeAssistant, &id);
                true
            }
        }
    };

    Some(Admission {
        receipt: NotificationReceipt {
            command_id: delivery.command_id,
            session_generation: delivery.session_generation,
            accepted,
            expired,
        },
        wake_display,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use serde_json::{Value, json};

    use super::{
        MAX_PENDING_NOTIFICATIONS, NotificationDelivery, NotificationReceipt, NotificationSession,
        admit,
    };
    use crate::{
        live::{Reason, result_message},
        notifications::{MAX_NOTICE_TIMEOUT_S, Notice, NotificationCenter, Origin, Severity},
    };

    const NOW: u64 = 10_000;

    fn notice(id: &str, severity: Severity, message: &str) -> Notice {
        Notice {
            id: id.into(),
            title: format!("Notice {id}"),
            message: message.into(),
            severity,
            timeout_s: if matches!(severity, Severity::Error | Severity::Alarm) {
                0
            } else {
                MAX_NOTICE_TIMEOUT_S
            },
        }
    }

    fn command(id: &str, expires_at: u64, notice: &Notice) -> Value {
        json!({
            "type": "command",
            "command_id": id,
            "name": "notify",
            "value": notice,
            "expires_at": expires_at,
        })
    }

    fn take_delivery(
        session: &mut NotificationSession,
        id: &str,
        expires_at: u64,
        content: &Notice,
    ) -> NotificationDelivery {
        session
            .accept(&command(id, expires_at, content), NOW, &["notifications"])
            .unwrap()
    }

    fn receipt(
        delivery: &NotificationDelivery,
        accepted: bool,
        expired: bool,
    ) -> NotificationReceipt {
        NotificationReceipt {
            command_id: delivery.command_id.clone(),
            session_generation: delivery.session_generation,
            accepted,
            expired,
        }
    }

    #[test]
    fn pending_capacity_is_four_and_expired_result_slots_are_reclaimed() {
        let mut session = NotificationSession::new();
        let mut deliveries = Vec::new();
        for index in 0..MAX_PENDING_NOTIFICATIONS {
            deliveries.push(take_delivery(
                &mut session,
                &format!("full-{index}"),
                NOW + 1,
                &notice(&format!("n-{index}"), Severity::Info, "Waiting"),
            ));
        }
        let full = session
            .accept(
                &command(
                    "full-extra",
                    NOW + 1,
                    &notice("extra", Severity::Info, "Waiting"),
                ),
                NOW,
                &["notifications"],
            )
            .unwrap_err();
        assert_eq!(full.command_id.as_deref(), Some("full-extra"));
        assert_eq!(full.reason, Reason::Failed);

        let expired_receipt = receipt(&deliveries[0], true, false);
        assert_eq!(
            session.take_result(&expired_receipt, NOW + 6),
            None,
            "the result is outside expires_at + 5"
        );
        assert!(
            session
                .accept(
                    &command(
                        "after-window",
                        NOW + 20,
                        &notice("new", Severity::Info, "Waiting")
                    ),
                    NOW + 6,
                    &["notifications"],
                )
                .is_ok()
        );
    }

    #[test]
    fn expired_delivery_gets_an_explicit_expired_receipt_and_cleans_old_notices() {
        let mut session = NotificationSession::new();
        let mut center = NotificationCenter::new();
        center
            .publish(
                Origin::HomeAssistant,
                Notice {
                    timeout_s: 1,
                    ..notice("stale", Severity::Info, "Old")
                },
                0,
            )
            .unwrap();
        let delivery = take_delivery(
            &mut session,
            "expired",
            NOW + 1,
            &notice("new", Severity::Warning, "Late"),
        );
        let admission = admit(&mut center, delivery, NOW + 1, 1_000).unwrap();
        assert!(admission.receipt.expired);
        assert!(!admission.receipt.accepted);
        assert!(!admission.wake_display);
        assert!(center.is_empty());
        assert_eq!(
            session.take_result(&admission.receipt, NOW + 1),
            Some(result_message("expired", Err(Reason::Expired)))
        );
    }

    #[test]
    fn dropped_session_cancels_delivery_lease() {
        let delivery = {
            let mut session = NotificationSession::default();
            take_delivery(
                &mut session,
                "cancelled",
                NOW + 5,
                &notice("cancelled", Severity::Info, "Cancelled"),
            )
        };
        assert!(!delivery.active.load(Ordering::Acquire));
        let mut center = NotificationCenter::new();
        assert!(admit(&mut center, delivery, NOW, 0).is_none());
        assert!(center.is_empty());
    }

    #[test]
    fn session_generation_protects_reused_ids_without_consuming_current_result() {
        let mut old_session = NotificationSession::new();
        let old_delivery = take_delivery(
            &mut old_session,
            "reused",
            NOW + 10,
            &notice("old", Severity::Info, "Old"),
        );
        let stale = receipt(&old_delivery, true, false);
        drop(old_session);

        let mut new_session = NotificationSession::new();
        let current = take_delivery(
            &mut new_session,
            "reused",
            NOW + 10,
            &notice("new", Severity::Info, "New"),
        );
        assert!(new_session.take_result(&stale, NOW).is_none());
        assert_eq!(
            new_session.take_result(&receipt(&current, true, false), NOW),
            Some(result_message("reused", Ok(())))
        );
    }

    #[test]
    fn duplicate_command_ids_are_refused_even_after_the_ui_slot_was_released() {
        let mut session = NotificationSession::new();
        let delivery = take_delivery(
            &mut session,
            "once",
            NOW + 10,
            &notice("one", Severity::Info, "Once"),
        );
        let _ = session.take_result(&receipt(&delivery, true, false), NOW);
        let duplicate = session
            .accept(
                &command("once", NOW + 10, &notice("one", Severity::Info, "Once")),
                NOW,
                &["notifications"],
            )
            .unwrap_err();
        assert_eq!(duplicate.reason, Reason::Duplicate);
    }

    #[test]
    fn alarm_admission_wakes_only_when_a_new_or_changed_alarm_is_accepted() {
        let mut session = NotificationSession::new();
        let mut center = NotificationCenter::new();
        let low = take_delivery(
            &mut session,
            "low",
            NOW + 20,
            &notice("ordinary", Severity::Warning, "Check this"),
        );
        let first = admit(&mut center, low, NOW, 0).unwrap();
        assert!(!first.wake_display);

        let alarm = notice("alarm", Severity::Alarm, "Door open");
        let new_alarm = take_delivery(&mut session, "alarm-1", NOW + 20, &alarm);
        let first_alarm = admit(&mut center, new_alarm, NOW, 0).unwrap();
        assert!(first_alarm.receipt.accepted);
        assert!(first_alarm.wake_display);
        assert_eq!(
            center.next().map(|entry| entry.notice.severity),
            Some(Severity::Alarm)
        );

        let repeat = take_delivery(&mut session, "alarm-2", NOW + 20, &alarm);
        let repeated_alarm = admit(&mut center, repeat, NOW, 0).unwrap();
        assert!(repeated_alarm.receipt.accepted);
        assert!(!repeated_alarm.wake_display);

        let changed = take_delivery(
            &mut session,
            "alarm-3",
            NOW + 20,
            &notice("alarm", Severity::Alarm, "Door still open"),
        );
        let changed_alarm = admit(&mut center, changed, NOW, 0).unwrap();
        assert!(changed_alarm.receipt.accepted);
        assert!(changed_alarm.wake_display);
        assert_eq!(
            center.next().map(|entry| entry.notice.message.as_str()),
            Some("Door still open")
        );
    }

    #[test]
    fn serialized_delivery_omits_the_local_cancellation_lease() {
        let mut session = NotificationSession::new();
        let delivery = take_delivery(
            &mut session,
            "serial",
            NOW + 10,
            &notice("serial", Severity::Info, "Visible"),
        );
        let value = serde_json::to_value(delivery).unwrap();
        assert!(value.get("active").is_none());
        assert!(u32::try_from(value["session_generation"].as_u64().unwrap()).is_ok());
    }
}
