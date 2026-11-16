//! Firmware UI-thread adapter. No network or board calls enter the shared presenter.

use super::{generated::MainWindow, notification_view};
use njorun_app_core::display::DisplayController;
use njorun_app_core::notifications::{
    NotificationCenter, Severity,
    delivery::{NotificationDelivery, NotificationReceipt, admit},
};
use std::rc::Rc;

pub(super) enum Action {
    Read(String, String),
    Remove(String, String),
}

#[derive(Default)]
pub(super) struct Adapter {
    center: NotificationCenter,
    audio: njorun_app_core::notifications::audio::AudioScheduler,
}

impl Adapter {
    /// Runs only on the UI thread, before the worker confirms delivery to HA.
    pub(super) fn receive(
        &mut self,
        delivery: NotificationDelivery,
        now_unix: u64,
        now_ms: u64,
        display: &mut DisplayController,
    ) -> Option<NotificationReceipt> {
        let admission = admit(&mut self.center, delivery, now_unix, now_ms)?;
        if admission.wake_display {
            display.wake(now_ms);
        }
        Some(admission.receipt)
    }

    pub(super) fn audio_tick(
        &mut self,
        profiles: &njorun_app_core::notifications::audio::AudioProfiles,
        now_ms: u64,
        playing: bool,
    ) -> njorun_app_core::notifications::audio::AudioAction {
        self.audio.tick(&self.center, profiles, now_ms, playing)
    }

    pub(super) fn expire(&mut self, now_ms: u64) -> bool {
        self.center.expire(now_ms)
    }

    pub(super) fn action(&mut self, action: Action) {
        match action {
            Action::Read(origin, id) => {
                notification_view::read(&mut self.center, &origin, &id);
            }
            Action::Remove(origin, id) => {
                notification_view::remove(&mut self.center, &origin, &id);
            }
        }
    }

    pub(super) fn action_error(&mut self, message: &str, german: bool, now_ms: u64) {
        notification_view::publish_system(
            &mut self.center,
            "action",
            if german {
                "Aktion fehlgeschlagen"
            } else {
                "Action failed"
            },
            message,
            Severity::Error,
            0,
            now_ms,
        );
    }

    pub(super) fn render(&mut self, ui: &MainWindow, german: bool, omitted: usize, now_ms: u64) {
        notification_view::sync_conditions(&mut self.center, ui, german, omitted, None, now_ms);
        notification_view::render(ui, &self.center);
    }
}

/// Callbacks queue actions for the firmware's UI owner instead of borrowing it reentrantly.
pub(super) fn install(ui: &MainWindow, send: impl Fn(Action) + 'static) {
    let send = Rc::new(send);
    let read = Rc::clone(&send);
    ui.on_read_notice(move |origin, id| read(Action::Read(origin.to_string(), id.to_string())));
    ui.on_remove_notice(move |origin, id| send(Action::Remove(origin.to_string(), id.to_string())));
}

#[cfg(test)]
#[path = "../../../crates/simulator/tests/support/firmware_notification_qualification.rs"]
mod tests;
