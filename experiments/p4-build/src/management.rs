//! Pairing with the Njörun integration and the encrypted management session.
//!
//! Runs on the Home Assistant worker's WebSocket. Without a stored binding the tablet
//! announces itself (`njorun/announce`) and shows the comparison code until an administrator
//! approves it in Home Assistant; then it stores the binding and opens a Noise session. With a
//! binding it opens the session directly, on every connection with a fresh handshake.
//! Configuration events are decrypted here; applying them follows in #62.

use std::time::{Duration, Instant};

use njorun_app_core::identity::TabletIdentity;
use njorun_app_core::install::{
    Context, InstallGate, Outcome, ProgressPacer, Stage, core_version, outcome_message,
    progress_message, result_message as install_result,
};
use njorun_app_core::live::{
    AudioTelemetry, Backlight, Command, CommandGate, Reason, ResetReason, Telemetry,
    TelemetryPacer, result_message,
};
use njorun_app_core::network_message::{accept_network, result_message as network_result};
use njorun_app_core::notifications::delivery::{
    NotificationDelivery, NotificationReceipt, NotificationSession,
};
use njorun_app_core::ota::{self, BootValidator, PendingInstall, Step};
use njorun_app_core::settings::{
    AppliedSettings, Configuration, STORAGE_REFUSAL, accept_configuration, rejected_message,
};
use njorun_management::{
    Announcement, Handshake, Session, announce_request, live_parts, network_offered, ota_offered,
    parse_announce, public_key, refusals_offered, session_start_request,
};
use serde_json::{Value, json};

use crate::{board, network_apply, store};

const REQUEST_TIMEOUT_MS: u32 = 15_000;
const REPLY_BUFFER_BYTES: usize = 8 * 1024;
const ANNOUNCE_EVERY: Duration = Duration::from_secs(10);
const CONFLICT_RETRY: Duration = Duration::from_secs(60);
const SESSION_RETRY: Duration = Duration::from_secs(30);
/// Retry while Home Assistant reloads the integration.
const RELOAD_RETRY: Duration = Duration::from_secs(3);
/// How often to check whether the integration was installed meanwhile.
const INSTALL_CHECK: Duration = Duration::from_secs(60);

/// How often the telemetry pacer is consulted.
const TELEMETRY_CHECK: Duration = Duration::from_secs(1);

/// Live commands and telemetry of one session (decision D6). It starts empty with every new
/// session, so no command or telemetry state survives a reconnect.
struct Live {
    offered: Vec<&'static str>,
    gate: CommandGate,
    pacer: TelemetryPacer,
    started: Instant,
    next_check: Instant,
    /// What the display shows now, as the UI last reported it.
    backlight: Backlight,
    reset_reason: ResetReason,
    /// Whether the session negotiated `ota` (decision D7).
    ota: bool,
    /// Whether the session negotiated the network messages (plan 006).
    network: bool,
    /// Whether Home Assistant understands `rejected` (plan 006, O4).
    refusals: bool,
    /// Validates notification commands and keeps their UI admissions tied to this session.
    notifications: NotificationSession,
    sounds: crate::sound_store::SoundTransfer,
    last_asset_status: Option<Value>,
    next_asset_check: Instant,
    installs: InstallGate,
}

impl Live {
    fn new(
        offered: Vec<&'static str>,
        ota: bool,
        network: bool,
        refusals: bool,
        backlight: Backlight,
    ) -> Self {
        Self {
            offered,
            ota,
            network,
            refusals,
            notifications: NotificationSession::new(),
            sounds: crate::sound_store::SoundTransfer::new(std::path::PathBuf::from(
                crate::audio::ASSET_ROOT,
            )),
            last_asset_status: None,
            next_asset_check: Instant::now(),
            installs: InstallGate::new(),
            gate: CommandGate::new(),
            pacer: TelemetryPacer::new(),
            started: Instant::now(),
            next_check: Instant::now(),
            backlight,
            reset_reason: ResetReason::from_board(&board::reset_reason()),
        }
    }

    fn telemetry(&self) -> Telemetry {
        Telemetry {
            firmware_version: option_env!("NJORUN_VERSION")
                .unwrap_or(concat!(env!("CARGO_PKG_VERSION"), "-d1001"))
                .to_owned(),
            uptime_s: u32::try_from(board::uptime_ms() / 1000).unwrap_or(u32::MAX),
            rssi_dbm: board::wifi_rssi(),
            free_heap: board::free_heap(),
            reset_reason: self.reset_reason,
            backlight: self.backlight,
            audio: board::audio_status().map(|status| AudioTelemetry {
                input_enabled: status.input_enabled,
                output_enabled: status.output_enabled,
                output_muted: status.output_muted,
                output_volume: status.output_volume,
                input_gain_db: status.input_gain_db,
                activity: status.activity,
            }),
        }
    }
}

/// What this firmware can do. The tablet announces it when pairing and repeats it in every
/// session confirmation (decision D8), so a capability added by an update reaches Home
/// Assistant without pairing again.
pub(crate) fn capabilities() -> Value {
    let mut capabilities = json!({
        "orientations": ["portrait", "landscape", "portrait_flipped", "landscape_flipped"],
        "brightness": true,
        "camera_motion": true,
        "live": ["wake", "backlight", "telemetry", "notifications"],
        // The interfaces the network messages can set (plan 006). The D1001 has Wi-Fi only.
        "network": network_apply::interfaces(),
    });
    if crate::audio::available() {
        capabilities["notification_audio"] = json!(true);
    }
    if board::asset_storage_available() {
        capabilities["asset_storage"] = json!(true);
        capabilities["live"]
            .as_array_mut()
            .expect("live array")
            .push(json!("sounds"));
    }
    if board::audio_status().is_some() {
        capabilities["audio"] = json!({
            "input_channels": 2,
            "output_channels": 1,
            "duplex": true,
            "sample_rates": [16000],
            "formats": ["pcm_s16le"],
            "signals": ["doorbell", "emergency"],
        });
        capabilities["live"]
            .as_array_mut()
            .expect("live array")
            .push(json!("audio"));
    }
    // Reported only when the flashed partition table has two OTA slots (read at runtime) and the
    // built-in release keys are usable; other layouts update through the installer page.
    if let Some(device) = crate::ota::Device::probe() {
        capabilities["ota"] = device.capability().clone();
    }
    capabilities
}

/// What the dashboard shows about the link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Status {
    /// The Njörun integration is not installed in Home Assistant.
    NotInstalled,
    /// Waiting for an administrator; the code to compare.
    Waiting(String),
    /// Another tablet key is paired under this tablet's ID.
    Conflict,
    /// Paired, but the session is not up (retrying).
    Disconnected,
    Connected,
}

enum State {
    NotInstalled,
    Waiting(String),
    Conflict,
    Disconnected,
    Active(Session, Live),
}

pub(crate) struct Link {
    identity: TabletIdentity,
    public: [u8; 32],
    state: State,
    next_try: Instant,
    reported: Option<Status>,
    /// What the tablet last stored and applied from Home Assistant.
    applied: AppliedSettings,
    /// The operation whose acknowledgement waits for the UI to show the new settings.
    awaiting_ack: Option<(String, u64)>,
    /// Origin of the Home Assistant connection: an install must download from it.
    ha_origin: Option<String>,
    /// An install that switched the boot slot and still has to report its outcome.
    pending_install: Option<PendingInstall>,
    /// Decides when a freshly installed firmware marks itself valid (or rolls back).
    validator: BootValidator,
}

/// What an event of the management subscription means for the caller.
pub(crate) enum Handled {
    /// Not a management event: pass it on.
    NotMine,
    /// Consumed (decoded, ignored or the session ended).
    Consumed,
    /// A new configuration was accepted, stored and must now be applied by the UI; call
    /// `acknowledge` once it is.
    Settings(Box<AppliedSettings>),
    /// A live command that passed every check; the UI carries it out and the caller then
    /// reports the outcome with `command_done`.
    Live(Command),
    /// A notification command that passed transport checks; the UI admits it and returns a
    /// receipt with `notification_done`.
    Notification(NotificationDelivery),
}

enum CallError {
    /// Home Assistant answered with an error: its code and message.
    Refused(String, String),
    Transport(String),
}

impl CallError {
    fn describe(&self) -> String {
        match self {
            Self::Refused(code, message) => format!("{code}: {message}"),
            Self::Transport(reason) => reason.clone(),
        }
    }
}

/// Sends one request with a fresh id and returns that id and the `result`.
fn call(next_id: &mut u64, mut message: Value) -> Result<(u64, Value), CallError> {
    let id = *next_id;
    *next_id += 1;
    message["id"] = json!(id);
    let mut buffer = vec![0_u8; REPLY_BUFFER_BYTES];
    let length = board::ha_request(&message.to_string(), &mut buffer, REQUEST_TIMEOUT_MS)
        .map_err(|code| CallError::Transport(format!("request failed: {code}")))?;
    let reply: Value = serde_json::from_slice(&buffer[..length])
        .map_err(|_| CallError::Transport("unreadable reply".to_owned()))?;
    if reply["success"] == true {
        return Ok((id, reply["result"].clone()));
    }
    Err(CallError::Refused(
        reply["error"]["code"]
            .as_str()
            .unwrap_or("error")
            .to_owned(),
        reply["error"]["message"].as_str().unwrap_or("").to_owned(),
    ))
}

impl Link {
    /// Opens the link on a fresh HA connection; `None` without a tablet identity.
    pub(crate) fn open(next_id: &mut u64, ha_url: &str) -> Option<Self> {
        let identity = store::identity()?;
        let public = match public_key(identity.private_key()) {
            Ok(public) => public,
            Err(error) => {
                log::error!(target: "mgmt", "tablet public key unavailable: {error}");
                return None;
            }
        };
        let pending_install = store::pending_install();
        let awaiting_verdict = board::ota_verdict_pending();
        if awaiting_verdict && pending_install.is_none() {
            // Not installed through the install protocol (flashed over USB): nobody to
            // confirm it, so it is not held to the confirmation window.
            if let Err(code) = board::ota_mark_valid() {
                log::warn!(target: "mgmt", "marking the running image valid failed: error {code}");
            }
        }
        let validator = BootValidator::new(
            awaiting_verdict,
            pending_install.is_some(),
            board::uptime_ms(),
        );
        let mut link = Self {
            identity,
            public,
            state: State::Disconnected,
            next_try: Instant::now(),
            reported: None,
            applied: store::applied_settings().unwrap_or_default(),
            awaiting_ack: None,
            ha_origin: ota::origin_of(ha_url),
            pending_install,
            validator,
        };
        link.connect(next_id);
        Some(link)
    }

    fn connect(&mut self, next_id: &mut u64) {
        if let Some((binding_id, ha_public)) = store::binding() {
            self.start_session(next_id, &binding_id, &ha_public);
        } else {
            self.announce(next_id);
        }
    }

    fn announce(&mut self, next_id: &mut u64) {
        let name = njorun_management::pairing::tablet_name(self.identity.tablet_id());
        let request = announce_request(
            self.identity.tablet_id(),
            &name,
            &self.public,
            &capabilities(),
        );
        let result = match call(next_id, request) {
            Ok((_, result)) => result,
            Err(CallError::Refused(code, _)) if code == "unknown_command" => {
                if !matches!(self.state, State::NotInstalled) {
                    log::info!(target: "mgmt", "Njörun integration is not installed in Home Assistant");
                }
                self.state = State::NotInstalled;
                self.next_try = Instant::now() + INSTALL_CHECK;
                return;
            }
            Err(error) => {
                log::warn!(target: "mgmt", "announcement failed: {}", error.describe());
                self.retry_later(SESSION_RETRY);
                return;
            }
        };
        match parse_announce(&result, &self.public) {
            Ok(Announcement::Pending { code }) => {
                if !matches!(&self.state, State::Waiting(shown) if *shown == code) {
                    log::info!(target: "mgmt", "waiting for approval in Home Assistant, code {code}");
                }
                self.state = State::Waiting(code);
                self.next_try = Instant::now() + ANNOUNCE_EVERY;
            }
            Ok(Announcement::Approved {
                binding_id,
                ha_public,
            }) => {
                log::info!(target: "mgmt", "approved in Home Assistant as binding {binding_id}");
                store::save_binding(&binding_id, &ha_public);
                self.start_session(next_id, &binding_id, &ha_public);
            }
            Ok(Announcement::Conflict) => {
                log::warn!(target: "mgmt",
                    "another key is paired as {}; remove or replace that tablet in Home Assistant",
                    self.identity.tablet_id()
                );
                self.state = State::Conflict;
                self.next_try = Instant::now() + CONFLICT_RETRY;
            }
            Err(error) => {
                log::warn!(target: "mgmt", "unexpected announcement answer: {error}");
                self.retry_later(SESSION_RETRY);
            }
        }
    }

    fn start_session(&mut self, next_id: &mut u64, binding_id: &str, ha_public: &[u8; 32]) {
        match self.handshake(next_id, binding_id, ha_public) {
            Ok((session, offered, ota, network, refusals)) => {
                log::info!(target: "mgmt", "management session open, live parts: {offered:?}, ota: {ota}, network: {network}");
                let backlight = Backlight::from_setting(self.applied.settings.brightness);
                self.state = State::Active(
                    session,
                    Live::new(offered, ota, network, refusals, backlight),
                );
            }
            Err(CallError::Refused(_, message)) if message.contains("Unknown or revoked") => {
                log::warn!(target: "mgmt", "Home Assistant no longer knows this binding; pairing again");
                store::forget_binding();
                self.announce(next_id);
            }
            // The integration is reloading (for example after a tablet was removed): ask again
            // soon instead of waiting out the normal retry.
            Err(CallError::Refused(_, message)) if message.contains("not configured") => {
                log::info!(target: "mgmt", "the integration is reloading; trying again shortly");
                self.retry_later(RELOAD_RETRY);
            }
            Err(error) => {
                log::warn!(target: "mgmt", "management session failed: {}", error.describe());
                self.retry_later(SESSION_RETRY);
            }
        }
    }

    fn handshake(
        &self,
        next_id: &mut u64,
        binding_id: &str,
        ha_public: &[u8; 32],
    ) -> Result<(Session, Vec<&'static str>, bool, bool, bool), CallError> {
        let local = |error: njorun_management::Error| CallError::Transport(error.to_string());
        let mut reported = capabilities();
        // Old integrations reject unknown live parts rather than ignoring them.
        if call(next_id, json!({"type": "njorun/video/support"}))
            .is_ok_and(|(_, result)| result["supported"] == true)
        {
            if let Some(parts) = reported["live"].as_array_mut() {
                parts.push(json!("video"));
            }
        }
        let (_, start) = call(next_id, session_start_request(binding_id))?;
        let (handshake, request) =
            Handshake::begin(&start, binding_id, self.identity.private_key(), ha_public)
                .map_err(local)?;
        let (_, response) = call(next_id, request)?;
        let (mut session, subscribe) = handshake
            .finish(&response, Some(&reported))
            .map_err(local)?;
        let (subscription_id, result) = call(next_id, subscribe)?;
        session.attach(subscription_id);
        // An integration without D6 offers no live part, so the tablet sends no live frames.
        let offered = live_parts(&result).map_err(local)?;
        // Likewise without D7: the tablet then answers an install with `incompatible`.
        let ota = ota_offered(&result).map_err(local)?;
        // Likewise without plan 006: the tablet then sends no `network_result`.
        let network = network_offered(&result).map_err(local)?;
        // And without O4: the tablet then sends no `rejected`.
        let refusals = refusals_offered(&result).map_err(local)?;
        Ok((session, offered, ota, network, refusals))
    }

    pub(crate) fn video_offered(&self) -> bool {
        matches!(&self.state, State::Active(_, live) if live.offered.contains(&"video"))
    }

    fn retry_later(&mut self, after: Duration) {
        if !matches!(self.state, State::Waiting(_) | State::Conflict) {
            self.state = State::Disconnected;
        }
        self.next_try = Instant::now() + after;
    }

    /// Re-announces while waiting, checks for a newly installed integration and retries a lost
    /// session. Cheap when nothing is due.
    pub(crate) fn tick(&mut self, next_id: &mut u64) {
        if matches!(self.state, State::Active(..)) || Instant::now() < self.next_try {
            return;
        }
        self.connect(next_id);
    }

    /// Takes an event of the management subscription.
    pub(crate) fn handle(&mut self, next_id: &mut u64, message: &[u8], id: Option<u64>) -> Handled {
        let State::Active(session, _) = &mut self.state else {
            return Handled::NotMine;
        };
        if id.is_none() || id != session.subscription_id() {
            return Handled::NotMine;
        }
        let Ok(event) = serde_json::from_slice::<Value>(message) else {
            return Handled::Consumed;
        };
        match session.decode(&event) {
            Ok(message) if message["type"] == "configuration" => {
                self.configuration(next_id, &message)
            }
            Ok(message) if message["type"] == "command" => self.command(next_id, &message),
            Ok(message) if message["type"] == "install" => self.install(next_id, &message),
            Ok(message) if message["type"] == "network" => self.network(next_id, &message),
            Ok(message) => {
                log::info!(target: "mgmt", "management message {} ignored", message["type"]);
                Handled::Consumed
            }
            Err(error) => {
                log::warn!(target: "mgmt", "management session ended: {error}");
                self.retry_later(Duration::from_secs(5));
                Handled::Consumed
            }
        }
    }

    fn configuration(&mut self, next_id: &mut u64, message: &Value) -> Handled {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        let Configuration {
            operation_id,
            candidate,
            log_sink,
        } = match accept_configuration(&self.applied, message, now) {
            Ok(accepted) => accepted,
            Err(rejection) => {
                log::warn!(target: "mgmt", "configuration revision {} refused: {}", message["revision"], rejection.wire());
                self.refuse(next_id, message, rejection.wire());
                return Handled::Consumed;
            }
        };
        if !store::save_applied_settings(&candidate) {
            // Not stored, so not acknowledged: HA keeps showing the last applied state.
            self.refuse(next_id, message, STORAGE_REFUSAL);
            return Handled::Consumed;
        }
        if let Some(sink) = &log_sink {
            // Best effort and independent of the settings: a failed write only means the
            // next configuration carries it again.
            store::save_log_sink(sink);
            crate::logging::set_sink(Some(sink));
        }
        log::info!(target: "mgmt", "configuration revision {} stored", candidate.revision);
        self.awaiting_ack = Some((operation_id, candidate.revision));
        self.applied = candidate.clone();
        Handled::Settings(Box::new(candidate))
    }

    /// Tells Home Assistant why a configuration was not applied, on a session that negotiated
    /// it. Without the identifiers of the message there is nothing to match the answer with.
    fn refuse(&mut self, next_id: &mut u64, message: &Value, reason: &str) {
        let State::Active(_, live) = &self.state else {
            return;
        };
        if !live.refusals {
            return;
        }
        if let Some(answer) = rejected_message(message, reason) {
            self.send_frame(next_id, &answer);
        }
    }

    /// Reports the stored settings as applied, once the UI has shown them.
    pub(crate) fn acknowledge(&mut self, next_id: &mut u64, revision: u64) {
        let Some((operation_id, expected)) = self.awaiting_ack.take() else {
            return;
        };
        if expected != revision {
            self.awaiting_ack = Some((operation_id, expected));
            return;
        }
        let State::Active(session, _) = &mut self.state else {
            return;
        };
        let payload = json!({
            "type": "applied",
            "operation_id": operation_id,
            "revision": revision,
            "settings": self.applied.settings,
        });
        let result = session
            .frame_request(&payload)
            .map_err(|error| CallError::Transport(error.to_string()))
            .and_then(|request| call(next_id, request));
        match result {
            Ok(_) => {
                log::info!(target: "mgmt", "configuration revision {revision} applied and acknowledged")
            }
            Err(error) => {
                log::warn!(target: "mgmt", "acknowledging revision {revision} failed: {}", error.describe());
            }
        }
    }

    fn now_secs() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs())
    }

    /// Checks a live command. A refused one is answered at once and nothing reaches the UI.
    fn command(&mut self, next_id: &mut u64, message: &Value) -> Handled {
        if message["name"]
            .as_str()
            .is_some_and(|name| name.starts_with("sound_"))
        {
            let free = board::asset_storage_info()
                .map_or(0, |(total, used)| u64::from(total.saturating_sub(used)));
            let result = match &mut self.state {
                State::Active(_, live) => live.sounds.handle(
                    message,
                    Self::now_secs(),
                    live.offered.contains(&"sounds") && board::asset_storage_available(),
                    free,
                ),
                _ => None,
            };
            if let Some(mut result) = result {
                // Storage status precedes the ACK so HA can preflight its next upload immediately.
                if !self.report_assets(next_id, true) && result["ok"] == true {
                    result = result_message(
                        message["command_id"].as_str().unwrap_or(""),
                        Err(Reason::Failed),
                    );
                }
                self.send_frame(next_id, &result);
            }
            return Handled::Consumed;
        }
        if matches!(
            message["name"].as_str(),
            Some("notify" | "dismiss_notification")
        ) {
            let decision = match &mut self.state {
                State::Active(_, live) => {
                    live.notifications
                        .accept(message, Self::now_secs(), &live.offered)
                }
                _ => return Handled::Consumed,
            };
            return match decision {
                Ok(delivery) => Handled::Notification(delivery),
                Err(refusal) => {
                    log::warn!(target: "mgmt", "notification command refused: {:?}", refusal.reason);
                    if let Some(result) = refusal.result() {
                        self.send_frame(next_id, &result);
                    }
                    Handled::Consumed
                }
            };
        }

        let decision = match &mut self.state {
            State::Active(_, live) => live.gate.accept(message, Self::now_secs(), &live.offered),
            _ => return Handled::Consumed,
        };
        match decision {
            Ok(command) => Handled::Live(command),
            Err(refusal) => {
                log::warn!(target: "mgmt", "live command refused: {:?}", refusal.reason);
                if let Some(result) = refusal.result() {
                    self.send_frame(next_id, &result);
                }
                Handled::Consumed
            }
        }
    }

    /// A `network` message (plan 006). A refusal is answered at once. Values that pass are tried
    /// by `network_apply`, which may drop this session on purpose; the result of a trial is
    /// reported by whichever session is open afterwards (see `report_network`).
    fn network(&mut self, next_id: &mut u64, message: &Value) -> Handled {
        let State::Active(_, live) = &self.state else {
            return Handled::Consumed;
        };
        if !live.network {
            log::warn!(target: "mgmt", "network message ignored: not negotiated");
            return Handled::Consumed;
        }
        let state = network_apply::state(true);
        let request = match accept_network(
            message,
            Self::now_secs(),
            store::network_revision(),
            &network_apply::interfaces(),
        ) {
            Ok(request) => request,
            Err(refusal) => {
                log::warn!(target: "mgmt", "network message refused: {:?}", refusal.rejection);
                if let Some(result) = refusal.result(&state) {
                    self.send_frame(next_id, &result);
                }
                return Handled::Consumed;
            }
        };
        match network_apply::begin(&request) {
            network_apply::Begun::Answer(outcome) => {
                let result = network_result(
                    &request.operation_id,
                    request.revision,
                    outcome,
                    &network_apply::state(true),
                );
                self.send_frame(next_id, &result);
            }
            network_apply::Begun::Deferred => {}
        }
        Handled::Consumed
    }

    /// Reports the result of a network trial that finished, once a session is open to carry it.
    /// A tablet that did not negotiate the messages drops the record, because the integration
    /// would close the session for a frame it did not ask for.
    fn report_network(&mut self, next_id: &mut u64) {
        let State::Active(_, live) = &self.state else {
            return;
        };
        let negotiated = live.network;
        let Some(pending) = network_apply::pending() else {
            return;
        };
        if !negotiated {
            network_apply::reported();
            return;
        }
        let result = network_result(
            &pending.operation_id,
            pending.revision,
            pending.outcome,
            &network_apply::state(true),
        );
        match self.send_frame_result(next_id, &result) {
            Ok(()) => {
                log::info!(target: "mgmt", "network revision {} reported", pending.revision);
                network_apply::reported();
            }
            // Home Assistant read it and said no: sending it again on every session would
            // only repeat the refusal.
            Err(CallError::Refused(code, _)) => {
                log::warn!(target: "mgmt", "network revision {} refused by Home Assistant ({code}); dropped", pending.revision);
                network_apply::reported();
            }
            Err(CallError::Transport(reason)) => {
                log::warn!(target: "mgmt", "reporting network revision {} failed: {reason}", pending.revision);
            }
        }
    }

    /// Reports the outcome of a live command that the UI carried out.
    pub(crate) fn command_done(&mut self, next_id: &mut u64, command_id: &str, ok: bool) {
        let outcome = if ok { Ok(()) } else { Err(Reason::Failed) };
        self.send_frame(next_id, &result_message(command_id, outcome));
    }

    /// Sends an admission result only if its receipt still belongs to this active session.
    pub(crate) fn notification_done(&mut self, next_id: &mut u64, receipt: &NotificationReceipt) {
        let result = match &mut self.state {
            State::Active(_, live) => live.notifications.take_result(receipt, Self::now_secs()),
            _ => None,
        };
        if let Some(result) = result {
            self.send_frame(next_id, &result);
        }
    }

    /// Takes what the display shows now; the next telemetry carries it.
    pub(crate) fn set_backlight(&mut self, backlight: Backlight) {
        if let State::Active(_, live) = &mut self.state {
            live.backlight = backlight;
        }
    }

    /// Sends telemetry when it is due (on change and as a heartbeat, see the protocol).
    pub(crate) fn report(&mut self, next_id: &mut u64) {
        self.report_assets(next_id, false);
        let State::Active(_, live) = &mut self.state else {
            return;
        };
        if !live.offered.contains(&"telemetry") || Instant::now() < live.next_check {
            return;
        }
        live.next_check = Instant::now() + TELEMETRY_CHECK;
        let telemetry = live.telemetry();
        let now_ms = u64::try_from(live.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if !live.pacer.due(now_ms, &telemetry) {
            return;
        }
        let Some(message) = telemetry.message() else {
            log::warn!(target: "mgmt", "telemetry out of range, not sent");
            return;
        };
        self.send_frame(next_id, &message);
    }

    fn report_assets(&mut self, next_id: &mut u64, force: bool) -> bool {
        let State::Active(_, live) = &mut self.state else {
            return false;
        };
        if !live.offered.contains(&"sounds") || !board::asset_storage_available() {
            return false;
        }
        if !force && Instant::now() < live.next_asset_check {
            return true;
        }
        live.next_asset_check = Instant::now() + Duration::from_secs(1);
        live.sounds.tick();
        let Ok((total, used)) = board::asset_storage_info() else {
            return false;
        };
        let Ok(catalog) =
            crate::sound_store::load_catalog(std::path::Path::new(crate::audio::ASSET_ROOT))
        else {
            return false;
        };
        let free = total.saturating_sub(used);
        let message = json!({"type":"asset_status","format_version":1,"total_bytes":total,
            "used_bytes":used,"free_bytes":free,"upload_free_bytes":free.saturating_sub(65536),
            "max_sound_bytes":960000,"pcm_bytes_per_second":32000,
            "sounds":catalog.assets.iter().map(|asset| asset.id.as_str()).collect::<Vec<_>>()});
        if force || live.last_asset_status.as_ref() != Some(&message) {
            live.last_asset_status = Some(message.clone());
            self.send_frame(next_id, &message);
        }
        true
    }

    /// Encrypts and sends one tablet message; a failure ends nothing, the next one retries.
    fn send_frame(&mut self, next_id: &mut u64, payload: &Value) {
        self.send_frame_checked(next_id, payload);
    }

    /// Like `send_frame`, and says whether Home Assistant took the message.
    fn send_frame_checked(&mut self, next_id: &mut u64, payload: &Value) -> bool {
        let result = self.send_frame_result(next_id, payload);
        if let Err(error) = &result {
            log::warn!(target: "mgmt", "sending {} failed: {}", payload["type"], error.describe());
        }
        result.is_ok()
    }

    /// Like `send_frame_checked`, and says whether Home Assistant refused the message or the
    /// transport failed.
    fn send_frame_result(&mut self, next_id: &mut u64, payload: &Value) -> Result<(), CallError> {
        let State::Active(session, _) = &mut self.state else {
            return Err(CallError::Transport("no session".to_owned()));
        };
        session
            .frame_request(payload)
            .map_err(|error| CallError::Transport(error.to_string()))
            .and_then(|request| call(next_id, request))
            .map(|_| ())
    }

    /// The firmware install (decision D7): checks the message, answers it and, when it is
    /// accepted, downloads, verifies and writes the image on this thread. The management
    /// session stays open meanwhile; events and telemetry wait. After a verified image the
    /// tablet restarts into it; a failure before that leaves the running firmware untouched
    /// and ends with `install_outcome` `rolled_back`.
    fn install(&mut self, next_id: &mut u64, message: &Value) -> Handled {
        let decision = {
            let State::Active(_, live) = &mut self.state else {
                return Handled::Consumed;
            };
            let device = crate::ota::Device::probe();
            let context = Context {
                now: Self::now_secs(),
                offered: live.ota && device.is_some(),
                ha_origin: self.ha_origin.as_deref().unwrap_or(""),
                floor: None,
                running: core_version(crate::ota::VERSION),
                slot_bytes: device.as_ref().map_or(0, |device| device.slot_bytes),
            };
            live.installs
                .accept(message, &context)
                .map(|install| (install, device))
        };
        let (install, device) = match decision {
            Ok((install, Some(device))) => (install, device),
            Ok((install, None)) => {
                // Unreachable while `offered` requires a device; refuse instead of guessing.
                self.finish_install(next_id, &install.install_id);
                return Handled::Consumed;
            }
            Err(refusal) => {
                log::warn!(target: "mgmt", "install refused: {}", refusal.reason.as_str());
                if let Some(result) = refusal.result() {
                    self.send_frame(next_id, &result);
                }
                return Handled::Consumed;
            }
        };
        log::info!(target: "ota", "install {} of {} accepted", install.install_id, install.version);
        self.send_frame(next_id, &install_result(&install.install_id, Ok(())));
        let mut source = crate::ota::HaSource {
            base_url: install.url.clone(),
            token: install.token.clone(),
        };
        let mut slot = crate::ota::FlashSlot::new(PendingInstall {
            install_id: install.install_id.clone(),
            version: install.version.clone(),
        });
        let started = Instant::now();
        let mut pacer = ProgressPacer::new();
        let outcome = ota::run(
            &install,
            &device.hardware(),
            &device.keys,
            &mut source,
            &mut slot,
            &mut |stage, done, total| {
                let now_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                if pacer.due(now_ms, stage, done, total) {
                    if let Some(progress) =
                        progress_message(&install.install_id, stage, done, total)
                    {
                        self.send_frame(next_id, &progress);
                    }
                }
            },
        );
        match outcome {
            Ok(()) => {
                log::info!(target: "ota", "image {} verified; restarting into it", install.version);
                if let Some(progress) = progress_message(
                    &install.install_id,
                    Stage::Reboot,
                    install.size,
                    install.size,
                ) {
                    self.send_frame(next_id, &progress);
                }
                std::thread::sleep(Duration::from_millis(500));
                board::restart()
            }
            Err(failure) => {
                log::warn!(target: "ota", "install {} failed: {}", install.install_id, failure.as_str());
                self.finish_install(next_id, &install.install_id);
                Handled::Consumed
            }
        }
    }

    /// Ends the install on this session and reports the running version as the outcome of one
    /// that did not reach the reboot.
    fn finish_install(&mut self, next_id: &mut u64, install_id: &str) {
        if let State::Active(_, live) = &mut self.state {
            live.installs.finish();
        }
        if let Some(message) = outcome_message(install_id, Outcome::RolledBack, crate::ota::VERSION)
        {
            self.send_frame(next_id, &message);
        }
    }

    /// Marks a new firmware valid after a confirmed management session (or rolls back when
    /// none came within the window) and reports the outcome of the install that brought it.
    pub(crate) fn health(&mut self, next_id: &mut u64) {
        let confirmed = matches!(self.state, State::Active(..));
        crate::uplink::update(confirmed);
        network_apply::poll(confirmed);
        self.report_network(next_id);
        match self.validator.poll(board::uptime_ms(), confirmed) {
            Step::Wait => {}
            Step::MarkValid => match board::ota_mark_valid() {
                Ok(()) => {
                    log::info!(target: "ota", "new firmware confirmed by a management session")
                }
                Err(code) => {
                    log::warn!(target: "ota", "marking the new firmware valid failed: error {code}");
                    self.validator.mark_failed();
                }
            },
            Step::Rollback => {
                log::warn!(target: "ota", "no confirmed management session in time; rolling back");
                board::ota_rollback()
            }
        }
        if self.validator.waiting() || !confirmed {
            return;
        }
        let Some(pending) = self.pending_install.clone() else {
            return;
        };
        let boot_confirmed = !board::ota_verdict_pending();
        let Some((outcome, message)) = pending.outcome(crate::ota::VERSION, boot_confirmed) else {
            log::warn!(target: "ota", "install record unusable; dropped");
            store::clear_pending_install();
            self.pending_install = None;
            return;
        };
        if self.send_frame_checked(next_id, &message) {
            log::info!(target: "ota", "install {} reported as {}", pending.install_id, outcome.as_str());
            store::clear_pending_install();
            self.pending_install = None;
        }
    }

    /// The status, when it changed since the last call.
    pub(crate) fn changed_status(&mut self) -> Option<Status> {
        let status = match &self.state {
            State::NotInstalled => Status::NotInstalled,
            State::Waiting(code) => Status::Waiting(code.clone()),
            State::Conflict => Status::Conflict,
            State::Disconnected => Status::Disconnected,
            State::Active(..) => Status::Connected,
        };
        if self.reported.as_ref() == Some(&status) {
            return None;
        }
        self.reported = Some(status.clone());
        Some(status)
    }
}
