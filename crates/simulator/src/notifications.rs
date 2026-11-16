//! Simulator adapter for the shared notification center and Slint presentation.

use super::{MainWindow, ViewState, localized, notification_view};
use njorun_app_core::notifications::{Severity, delivery::admit};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(test)]
#[path = "../tests/support/notification_qualification.rs"]
mod tests;

pub(super) fn install(ui: &MainWindow, state: &Rc<RefCell<ViewState>>) {
    let remove_state = Rc::clone(state);
    let remove_window = ui.as_weak();
    ui.on_remove_notice(move |origin, id| {
        let state = remove_state.borrow();
        notification_view::remove(
            &mut state.notifications.borrow_mut(),
            origin.as_str(),
            id.as_str(),
        );
        if let Some(ui) = remove_window.upgrade() {
            render(&ui, &state);
        }
    });
    let state = Rc::clone(state);
    let weak = ui.as_weak();
    ui.on_read_notice(move |origin, id| {
        let state = state.borrow();
        notification_view::read(
            &mut state.notifications.borrow_mut(),
            origin.as_str(),
            id.as_str(),
        );
        if let Some(ui) = weak.upgrade() {
            render(&ui, &state);
        }
    });
}

pub(super) fn publish_system(
    state: &ViewState,
    id: &str,
    english: &str,
    german: &str,
    message: &str,
    severity: Severity,
    timeout_s: u32,
) {
    notification_view::publish_system(
        &mut state.notifications.borrow_mut(),
        id,
        localized(state, english, german),
        message,
        severity,
        timeout_s,
        state.now_ms(),
    );
}

pub(super) fn receive(
    ui: &MainWindow,
    state: &Rc<RefCell<ViewState>>,
    delivery: crate::NotificationDelivery,
) {
    let mut state = state.borrow_mut();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |d| d.as_secs());
    let now_ms = state.now_ms();
    let Some(admission) = admit(state.notifications.get_mut(), delivery, now, now_ms) else {
        return;
    };
    // The session bounds in-flight commands to four. Retry UI replies without blocking touches.
    if state.pending_notification_results.len() < 16 {
        state
            .pending_notification_results
            .push_back(admission.receipt);
    }
    if admission.wake_display {
        state.display_controller.wake(now_ms);
        state.update_display();
    }
    super::render(ui, &state);
}

pub(super) fn render(ui: &MainWindow, state: &ViewState) {
    let disconnected = matches!(
        state.runtime_status.as_str(),
        "Runtime disconnected" | "Runtime getrennt"
    );
    let mut center = state.notifications.borrow_mut();
    notification_view::sync_conditions(
        &mut center,
        ui,
        state.settings.settings.language == "de",
        state.omitted_entities,
        disconnected.then_some(state.runtime_status.as_str()),
        state.now_ms(),
    );
    notification_view::render(ui, &center);
}
