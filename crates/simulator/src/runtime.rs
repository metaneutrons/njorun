//! Simulator network worker. No UI code or GPIO assumptions live here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::ota::Ota;
use crate::{NotificationReceipt, RuntimeCommand, RuntimeEvent};
use njorun_app_core::{
    ActionAcknowledgement, AppCore, ConnectionStatus, DetailAction, PrimaryTap,
    live::{
        Action, Backlight, CommandGate, ResetReason, Telemetry, TelemetryPacer, result_message,
    },
    notifications::delivery::NotificationSession,
    settings::{AppliedSettings, Settings},
};
use njorun_ha_client::{
    ClientError, Connection, Credentials, ManagementSession, snapshot::Snapshot, storage,
};
use serde_json::{Value, json};

/// File ownership is per simulator identity; do not share this directory between processes.
pub struct RuntimeOptions {
    pub credentials: PathBuf,
    pub state_directory: PathBuf,
}

/// The live state of one management session (decision D6). The simulator has no display
/// power, so a wake command changes nothing visible and the backlight is only reported.
struct Live {
    gate: CommandGate,
    notification_session: NotificationSession,
    pacer: TelemetryPacer,
    backlight: Backlight,
    started: Instant,
    /// The scripted firmware install of decision D7.
    ota: Ota,
}

impl Live {
    /// A fresh session: the display shows the persistent `brightness` setting.
    fn new(settings: &Settings, ha_url: &str) -> Self {
        Self {
            ota: Ota::new(ha_url),
            gate: CommandGate::new(),
            notification_session: NotificationSession::new(),
            pacer: TelemetryPacer::new(),
            backlight: Backlight::from_setting(settings.brightness),
            started: Instant::now(),
        }
    }

    /// A newly applied configuration returns the display to the setting.
    const fn fall_back(&mut self, settings: &Settings) {
        self.backlight = Backlight::from_setting(settings.brightness);
    }

    fn telemetry(&self) -> Telemetry {
        Telemetry {
            firmware_version: self.ota.version.clone(),
            uptime_s: u32::try_from(self.started.elapsed().as_secs()).unwrap_or(u32::MAX),
            // A desktop has no Wi-Fi link or heap figure to report.
            rssi_dbm: None,
            free_heap: 0,
            reset_reason: ResetReason::PowerOn,
            backlight: self.backlight,
            audio: None,
        }
    }

    /// Carries out one decrypted `command` and sends its `command_result`.
    fn command(
        &mut self,
        message: &Value,
        connection: &mut Connection,
        session: &mut ManagementSession,
    ) -> Result<(), ClientError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ClientError::Protocol)?
            .as_secs();
        let result = match self.gate.accept(message, now, &session.live) {
            Ok(command) => {
                if let Action::Backlight { on, brightness } = &command.action {
                    self.backlight = self.backlight.after(*on, *brightness);
                }
                Some(result_message(&command.command_id, Ok(())))
            }
            Err(refusal) => refusal.result(),
        };
        if let Some(result) = result {
            session.send(connection, &result)?;
        }
        Ok(())
    }

    /// Notification results are deferred until the bounded UI center admits the command.
    fn notification(
        &mut self,
        message: &Value,
        connection: &mut Connection,
        session: &mut ManagementSession,
        events: &SyncSender<RuntimeEvent>,
    ) -> Result<(), ClientError> {
        let now = unix_seconds()?;
        match self
            .notification_session
            .accept(message, now, &session.live)
        {
            Ok(delivery) => emit(events, RuntimeEvent::Notification(delivery))?,
            Err(refusal) => {
                if let Some(result) = refusal.result() {
                    session.send(connection, &result)?;
                }
            }
        }
        Ok(())
    }

    /// Ignore stale UI results from a previous connection/session.
    fn notification_result(
        &mut self,
        receipt: &NotificationReceipt,
        connection: &mut Connection,
        session: &mut ManagementSession,
    ) -> Result<(), ClientError> {
        if let Some(result) = self
            .notification_session
            .take_result(receipt, unix_seconds()?)
        {
            session.send(connection, &result)?;
        }
        Ok(())
    }

    /// Checks one decrypted `install` and sends its `install_result`.
    fn install(
        &mut self,
        message: &Value,
        connection: &mut Connection,
        session: &mut ManagementSession,
    ) -> Result<(), ClientError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ClientError::Protocol)?
            .as_secs();
        self.ota.install(message, now, connection, session)
    }

    /// Sends telemetry when it is due.
    fn report(
        &mut self,
        connection: &mut Connection,
        session: &mut ManagementSession,
    ) -> Result<(), ClientError> {
        if session.ota {
            self.ota.tick(connection, session)?;
        }
        if !session.offers("telemetry") {
            return Ok(());
        }
        let telemetry = self.telemetry();
        let now_ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if self.pacer.due(now_ms, &telemetry) {
            let message = telemetry.message().ok_or(ClientError::Protocol)?;
            session.send(connection, &message)?;
        }
        Ok(())
    }
}

struct StateFiles {
    settings: PathBuf,
    cache: PathBuf,
    daylight: PathBuf,
    last_daylight: Option<bool>,
}

impl StateFiles {
    fn new(directory: &Path) -> Self {
        let daylight = directory.join("daylight.json");
        Self {
            settings: directory.join("settings.json"),
            cache: directory.join("dashboard.json"),
            last_daylight: storage::read(&daylight).ok(),
            daylight,
        }
    }

    fn update_daylight(
        &mut self,
        snapshot: &Snapshot,
        events: &SyncSender<RuntimeEvent>,
    ) -> Result<(), ClientError> {
        let value = match snapshot
            .states
            .get("sun.sun")
            .and_then(|state| state["state"].as_str())
        {
            Some("above_horizon") => true,
            Some("below_horizon") => false,
            _ => return Ok(()),
        };
        if self.last_daylight != Some(value) {
            storage::write(&self.daylight, &value)?;
            self.last_daylight = Some(value);
            emit(events, RuntimeEvent::Daylight(value))?;
        }
        Ok(())
    }
}

/// Run until Stop or until the UI receiver disappears. Network errors reconnect;
/// no home-control action is replayed across a reconnect.
///
/// # Errors
/// Returns a sanitized storage/authentication error for unusable local credentials.
pub fn run(
    options: &RuntimeOptions,
    commands: &Receiver<RuntimeCommand>,
    events: &SyncSender<RuntimeEvent>,
) -> Result<(), ClientError> {
    let mut credentials: Credentials = storage::read_private(&options.credentials)?;
    enable_notifications(&mut credentials);
    let mut files = StateFiles::new(&options.state_directory);
    let mut applied: AppliedSettings = if files.settings.exists() {
        storage::read(&files.settings)?
    } else {
        AppliedSettings::default()
    };
    if !applied.settings.is_valid(&["portrait", "landscape"]) {
        return Err(ClientError::Storage);
    }
    let mut core = AppCore::new();
    if let Some(daylight) = files.last_daylight {
        emit(events, RuntimeEvent::Daylight(daylight))?;
    }
    if let Ok(cache) = storage::read_bounded::<Snapshot>(&files.cache, 8 * 1024 * 1024) {
        rebuild(&mut core, &cache, &applied.settings)?;
        if files.last_daylight.is_none() {
            files.update_daylight(&cache, events)?;
        }
    }
    emit(events, RuntimeEvent::Settings(Box::new(applied.clone())))?;
    emit(events, RuntimeEvent::Dashboard(core.dashboard().clone()))?;
    let mut backoff = 1_u64;
    loop {
        if discard_actions(commands)? {
            return Ok(());
        }
        core.set_connection(ConnectionStatus::Synchronizing);
        emit(
            events,
            RuntimeEvent::Status("Connecting to Home Assistant".into()),
        )?;
        let result = connected(
            &credentials,
            &mut core,
            &mut applied,
            &mut files,
            commands,
            events,
        );
        if matches!(result, Ok(true)) {
            return Ok(());
        }
        if matches!(result, Err(ClientError::Authentication)) && credentials.refresh().is_ok() {
            storage::write(&options.credentials, &credentials)?;
            backoff = 1;
        }
        core.set_connection(ConnectionStatus::Offline);
        emit(events, RuntimeEvent::Dashboard(core.dashboard().clone()))?;
        let message = result.err().unwrap_or(ClientError::Connection).to_string();
        emit(
            events,
            RuntimeEvent::Status(format!("{message}. Reconnecting…")),
        )?;
        let jitter = u64::from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_millis()
                % 500,
        );
        let deadline = Instant::now() + Duration::from_millis(backoff * 1000 + jitter);
        while Instant::now() < deadline {
            if discard_actions(commands)? {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        backoff = (backoff * 2).min(30);
    }
}

#[allow(clippy::too_many_lines)] // One session's event loop; each arm is a short step.
fn connected(
    credentials: &Credentials,
    core: &mut AppCore,
    applied: &mut AppliedSettings,
    files: &mut StateFiles,
    commands: &Receiver<RuntimeCommand>,
    events: &SyncSender<RuntimeEvent>,
) -> Result<bool, ClientError> {
    let mut connection = Connection::connect(
        &credentials.ha_url,
        &credentials.access_token,
        credentials.allow_http,
    )?;
    let mut management = establish_management(&mut connection, credentials)?;
    let mut live = Live::new(&applied.settings, &credentials.ha_url);
    if management.is_none() {
        emit(
            events,
            RuntimeEvent::Status("Dashboard connected; Njörun management is unavailable".into()),
        )?;
    }
    let mut snapshot = Snapshot::fetch(&mut connection)?;
    if snapshot.states.keys().any(|id| id.starts_with("script."))
        && let Ok((_, services)) = connection.request(json!({"type":"get_services"}))
    {
        snapshot.set_script_fields(&services);
    }
    files.update_daylight(&snapshot, events)?;
    if discard_actions(commands)? {
        return Ok(true);
    }
    let omitted = rebuild(core, &snapshot, &applied.settings)?;
    emit(events, RuntimeEvent::EntityLimit(omitted))?;
    core.set_connection(ConnectionStatus::Ready);
    emit(events, RuntimeEvent::Dashboard(core.dashboard().clone()))?;
    if management.is_some() {
        emit(events, RuntimeEvent::Status("Connected".into()))?;
    }
    let mut pending_config: Option<Value> = None;
    let mut action_deadlines: BTreeMap<String, Instant> = BTreeMap::new();
    let mut pending_calls = PendingCalls::new();
    let mut cache_dirty = true;
    let mut last_cache_write = Instant::now();
    let mut last_heartbeat = Instant::now();
    loop {
        match commands.try_recv() {
            Ok(RuntimeCommand::Stop) | Err(TryRecvError::Disconnected) => return Ok(true),
            Ok(RuntimeCommand::NotificationResult(receipt)) => {
                if let Some(session) = management.as_mut() {
                    live.notification_result(&receipt, &mut connection, session)?;
                }
            }
            Ok(RuntimeCommand::SettingsApplied(revision)) => {
                if let (Some(config), Some(session)) = (&pending_config, management.as_mut())
                    && config["revision"].as_u64() == Some(revision)
                {
                    session.send(
                        &mut connection,
                        &json!({"type":"applied","operation_id":config["operation_id"],
                        "revision":revision,"settings":applied.settings}),
                    )?;
                    pending_config = None;
                }
            }
            Ok(RuntimeCommand::FetchImage { entity_id, path }) => {
                let endpoint = credentials.ha_url.clone();
                let token = credentials.access_token.clone();
                let allow_http = credentials.allow_http;
                let events = events.clone();
                std::thread::spawn(move || {
                    let result =
                        njorun_ha_client::images::fetch(&endpoint, &token, allow_http, &path)
                            .map_err(|error| error.to_string());
                    let _ = events.send(RuntimeEvent::Image {
                        entity_id,
                        path,
                        result,
                    });
                });
            }
            Ok(
                command @ (RuntimeCommand::Tap(_)
                | RuntimeCommand::Action { .. }
                | RuntimeCommand::MediaQuery { .. }),
            ) => {
                dispatch_command(command, core, &mut connection, events, &mut pending_calls)?;
            }
            Err(TryRecvError::Empty) => {}
        }
        if last_heartbeat.elapsed() >= Duration::from_secs(15) {
            heartbeat(
                &mut connection,
                credentials,
                &mut management,
                &mut live,
                &applied.settings,
                events,
            )?;
            last_heartbeat = Instant::now();
        }
        if let Some(event) = connection.poll()? {
            if event["type"] == "result" {
                receive_action_result(
                    &event,
                    &mut pending_calls,
                    &mut action_deadlines,
                    core,
                    events,
                )?;
            } else if let Some(session) = management.as_mut()
                && event["id"].as_u64() == Some(session.subscription_id)
            {
                let message = session.decode(&event)?;
                if message["type"] == "command" {
                    if matches!(
                        message["name"].as_str(),
                        Some("notify" | "dismiss_notification")
                    ) {
                        live.notification(&message, &mut connection, session, events)?;
                    } else {
                        live.command(&message, &mut connection, session)?;
                    }
                } else if message["type"] == "install" {
                    live.install(&message, &mut connection, session)?;
                } else {
                    apply_configuration(
                        &message,
                        applied,
                        core,
                        &snapshot,
                        &files.settings,
                        events,
                    )?;
                    live.fall_back(&applied.settings);
                    pending_config = Some(message);
                }
            } else if snapshot.apply_event(&event)? {
                files.update_daylight(&snapshot, events)?;
                let id = event["event"]["data"]["entity_id"]
                    .as_str()
                    .ok_or(ClientError::Protocol)?;
                if let Some(state) = snapshot.states.get(id) {
                    let mut state: njorun_app_core::HaEntityState =
                        serde_json::from_value(state.clone()).map_err(|_| ClientError::Protocol)?;
                    njorun_app_core::attributes::retain_entity_attributes(&mut state.attributes);
                    core.apply_state(state).map_err(|_| ClientError::Protocol)?;
                }
                let omitted = rebuild(core, &snapshot, &applied.settings)?;
                emit(events, RuntimeEvent::EntityLimit(omitted))?;
                emit(events, RuntimeEvent::Dashboard(core.dashboard().clone()))?;
                cache_dirty = true;
            }
        }
        if let Some(session) = management.as_mut() {
            live.report(&mut connection, session)?;
        }
        expire_pending_calls(&mut pending_calls, &mut connection, core, events)?;
        expire_actions(&mut action_deadlines, core, events)?;
        if cache_dirty && last_cache_write.elapsed() >= Duration::from_secs(1) {
            storage::write_bounded(&files.cache, &snapshot, 8 * 1024 * 1024)?;
            cache_dirty = false;
            last_cache_write = Instant::now();
        }
    }
}

fn heartbeat(
    connection: &mut Connection,
    credentials: &Credentials,
    management: &mut Option<ManagementSession>,
    live: &mut Live,
    settings: &Settings,
    events: &SyncSender<RuntimeEvent>,
) -> Result<(), ClientError> {
    connection.request(json!({"type":"ping"}))?;
    // HA's WebSocket can be ready before the integration has loaded.
    // Retry fresh device proof without interrupting a healthy dashboard.
    if management.is_none() {
        *management = establish_management(connection, credentials)?;
        *live = Live::new(settings, &credentials.ha_url);
        if management.is_some() {
            emit(events, RuntimeEvent::Status("Connected".into()))?;
        }
    }
    Ok(())
}

fn establish_management(
    connection: &mut Connection,
    credentials: &Credentials,
) -> Result<Option<ManagementSession>, ClientError> {
    match ManagementSession::establish(connection, credentials) {
        Ok(session) => Ok(Some(session)),
        Err(ClientError::Rejected) => Ok(None),
        Err(error) => Err(error),
    }
}

fn expire_actions(
    action_deadlines: &mut BTreeMap<String, Instant>,
    core: &mut AppCore,
    events: &SyncSender<RuntimeEvent>,
) -> Result<(), ClientError> {
    let expired: Vec<_> = action_deadlines
        .iter()
        .filter(|(_, deadline)| **deadline <= Instant::now())
        .map(|(id, _)| id.clone())
        .collect();
    for id in expired {
        action_deadlines.remove(&id);
        let feedback = core
            .dashboard()
            .entity(&id)
            .and_then(|tile| tile.action_feedback.as_ref());
        let changed = match feedback {
            Some(
                njorun_app_core::ActionFeedback::AcceptedAwaitingState { .. }
                | njorun_app_core::ActionFeedback::AcceptedAwaitingConfirmation { .. },
            ) => core.mark_unconfirmed(&id).is_ok(),
            Some(njorun_app_core::ActionFeedback::SceneRequested) => {
                core.clear_action_feedback(&id).is_ok()
            }
            _ => false,
        };
        if changed {
            emit(events, RuntimeEvent::Dashboard(core.dashboard().clone()))?;
        }
    }
    Ok(())
}

fn apply_configuration(
    config: &Value,
    applied: &mut AppliedSettings,
    core: &mut AppCore,
    snapshot: &Snapshot,
    settings_file: &Path,
    events: &SyncSender<RuntimeEvent>,
) -> Result<(), ClientError> {
    apply_configuration_with_writer(
        config,
        applied,
        core,
        snapshot,
        settings_file,
        events,
        storage::write,
    )
}

fn apply_configuration_with_writer(
    config: &Value,
    applied: &mut AppliedSettings,
    core: &mut AppCore,
    snapshot: &Snapshot,
    settings_file: &Path,
    events: &SyncSender<RuntimeEvent>,
    write: impl FnOnce(&Path, &AppliedSettings) -> Result<(), ClientError>,
) -> Result<(), ClientError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ClientError::Protocol)?
        .as_secs();
    if config["type"] != "configuration"
        || config["operation_id"]
            .as_str()
            .is_none_or(|id| id.is_empty() || id.len() > 128 || id.chars().any(char::is_control))
        || config["expires_at"]
            .as_u64()
            .is_none_or(|expires| expires <= now)
    {
        return Err(ClientError::Protocol);
    }
    let revision = config["revision"].as_u64().ok_or(ClientError::Protocol)?;
    let settings: Settings =
        serde_json::from_value(config["settings"].clone()).map_err(|_| ClientError::Protocol)?;
    let candidate = applied
        .candidate(revision, settings, &["portrait", "landscape"])
        .ok_or(ClientError::Protocol)?;
    let mut candidate_core = core.clone();
    let omitted = rebuild(&mut candidate_core, snapshot, &candidate.settings)?;
    let persisted = write(settings_file, &candidate);
    if let Err(error) = persisted {
        if error == ClientError::StorageCommitUncertain {
            // Rename committed the visible candidate. Keep memory consistent,
            // but do not permit an ACK until a later write confirms durability.
            *applied = candidate;
            *core = candidate_core;
        }
        return Err(error);
    }
    *applied = candidate;
    *core = candidate_core;
    // Publish the derived dashboard before the event which permits a UI ACK.
    // FIFO delivery then guarantees that new exclusions/order are rendered first.
    emit(events, RuntimeEvent::Dashboard(core.dashboard().clone()))?;
    emit(events, RuntimeEvent::Settings(Box::new(applied.clone())))?;
    emit(events, RuntimeEvent::EntityLimit(omitted))?;
    Ok(())
}

fn rebuild(
    core: &mut AppCore,
    snapshot: &Snapshot,
    settings: &Settings,
) -> Result<usize, ClientError> {
    let areas: Vec<njorun_app_core::AreaRegistryEntry> =
        serde_json::from_value(json!(snapshot.areas)).map_err(|_| ClientError::Protocol)?;
    let devices: Vec<njorun_app_core::DeviceRegistryEntry> =
        serde_json::from_value(json!(snapshot.devices)).map_err(|_| ClientError::Protocol)?;
    let mut entities: Vec<njorun_app_core::EntityRegistryEntry> =
        serde_json::from_value(json!(snapshot.entities)).map_err(|_| ClientError::Protocol)?;
    for entity in &mut entities {
        if settings.excludes(&entity.entity_id) {
            entity.hidden_by = Some("user".into());
        }
    }
    let mut states: Vec<njorun_app_core::HaEntityState> =
        serde_json::from_value(json!(snapshot.ordered_states()))
            .map_err(|_| ClientError::Protocol)?;
    states.retain(|state| !settings.excludes(&state.entity_id));
    for state in &mut states {
        njorun_app_core::attributes::retain_entity_attributes(&mut state.attributes);
    }
    let registered: std::collections::BTreeSet<_> = entities
        .iter()
        .map(|entity| entity.entity_id.as_str())
        .collect();
    let candidates = entities
        .iter()
        .filter(|entity| {
            entity.disabled_by.is_none()
                && entity.hidden_by.is_none()
                && entity.entity_category.as_deref() != Some("diagnostic")
        })
        .map(|entity| entity.entity_id.clone())
        .chain(
            states
                .iter()
                .filter(|state| !registered.contains(state.entity_id.as_str()))
                .map(|state| state.entity_id.clone()),
        );
    let selection = njorun_app_core::entity_selection::select(candidates, settings);
    entities.retain(|entity| selection.entity_ids.contains(&entity.entity_id));
    states.retain(|state| selection.entity_ids.contains(&state.entity_id));
    let order = settings.dashboard_order();
    core.refresh_from_ha(&areas, &devices, &entities, &states, &order)
        .map(|()| selection.omitted)
        .map_err(|_| ClientError::Limit)
}

fn emit(events: &SyncSender<RuntimeEvent>, event: RuntimeEvent) -> Result<(), ClientError> {
    events.send(event).map_err(|_| ClientError::Connection)
}

fn unix_seconds() -> Result<u64, ClientError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|_| ClientError::Protocol)
}

// Only this adapter advertises notifications. The firmware's capabilities remain independent.
fn enable_notifications(credentials: &mut Credentials) {
    let capabilities = credentials.capabilities.get_or_insert_with(|| {
        json!({
            "orientations": ["portrait", "landscape"], "brightness": true,
            "live": ["wake", "backlight", "telemetry"],
        })
    });
    if let Some(object) = capabilities.as_object_mut() {
        let live = object.entry("live").or_insert_with(|| json!([]));
        if let Some(parts) = live.as_array_mut()
            && !parts.iter().any(|part| part == "notifications")
        {
            parts.push(json!("notifications"));
        }
    }
}

fn discard_actions(commands: &Receiver<RuntimeCommand>) -> Result<bool, ClientError> {
    loop {
        match commands.try_recv() {
            Ok(RuntimeCommand::Stop) | Err(TryRecvError::Disconnected) => return Ok(true),
            Ok(
                RuntimeCommand::FetchImage { .. }
                | RuntimeCommand::Tap(_)
                | RuntimeCommand::Action { .. }
                | RuntimeCommand::MediaQuery { .. }
                | RuntimeCommand::NotificationResult(_)
                | RuntimeCommand::SettingsApplied(_),
            ) => {}
            Err(TryRecvError::Empty) => return Ok(false),
        }
    }
}

enum PendingCall {
    Action {
        entity_id: String,
        response_required: bool,
        sent: Instant,
    },
    MediaQuery {
        entity_id: String,
        generation: i32,
        response_required: bool,
        sent: Instant,
    },
}

type PendingCalls = BTreeMap<u64, PendingCall>;

fn receive_action_result(
    event: &Value,
    pending: &mut PendingCalls,
    deadlines: &mut BTreeMap<String, Instant>,
    core: &mut AppCore,
    events: &SyncSender<RuntimeEvent>,
) -> Result<(), ClientError> {
    let Some(pending_call) = event["id"].as_u64().and_then(|id| pending.remove(&id)) else {
        return Ok(());
    };
    if let PendingCall::MediaQuery {
        entity_id,
        generation,
        response_required,
        ..
    } = pending_call
    {
        if event["success"] == true {
            if response_required {
                emit(
                    events,
                    RuntimeEvent::MediaQueryResult {
                        entity_id,
                        generation,
                        value: event["result"].clone(),
                    },
                )?;
            }
        } else {
            emit(
                events,
                RuntimeEvent::MediaQueryError {
                    entity_id,
                    generation,
                    message: "Home Assistant rejected the media query".to_owned(),
                },
            )?;
        }
        return Ok(());
    }
    let PendingCall::Action {
        entity_id,
        response_required,
        ..
    } = pending_call
    else {
        unreachable!("media queries returned above");
    };
    let acknowledgement = if event["success"] == true {
        if response_required {
            emit(
                events,
                RuntimeEvent::ActionResult {
                    entity_id: entity_id.clone(),
                    value: event["result"].clone(),
                },
            )?;
        }
        ActionAcknowledgement::Accepted
    } else {
        let message = "Home Assistant rejected the action".to_owned();
        emit(
            events,
            RuntimeEvent::ActionError {
                entity_id: entity_id.clone(),
                message: message.clone(),
            },
        )?;
        ActionAcknowledgement::Rejected { reason: message }
    };
    match core.acknowledge(&entity_id, acknowledgement) {
        Ok(()) | Err(njorun_app_core::ActionError::NoPendingAction) => {}
        Err(_) => return Err(ClientError::Protocol),
    }
    if core.dashboard().entity(&entity_id).is_some_and(|tile| {
        matches!(
            tile.action_feedback,
            Some(
                njorun_app_core::ActionFeedback::AcceptedAwaitingState { .. }
                    | njorun_app_core::ActionFeedback::AcceptedAwaitingConfirmation { .. }
                    | njorun_app_core::ActionFeedback::SceneRequested
            )
        )
    }) {
        deadlines.insert(entity_id, Instant::now() + Duration::from_secs(5));
    } else {
        deadlines.remove(&entity_id);
    }
    emit(events, RuntimeEvent::Dashboard(core.dashboard().clone()))
}

fn expire_pending_calls(
    pending: &mut PendingCalls,
    connection: &mut Connection,
    core: &mut AppCore,
    events: &SyncSender<RuntimeEvent>,
) -> Result<(), ClientError> {
    let expired: Vec<_> = pending
        .iter()
        .filter(|(_, pending)| {
            let (response, sent) = match pending {
                PendingCall::Action {
                    response_required,
                    sent,
                    ..
                }
                | PendingCall::MediaQuery {
                    response_required,
                    sent,
                    ..
                } => (response_required, sent),
            };
            sent.elapsed() >= Duration::from_secs(if *response { 120 } else { 20 })
        })
        .map(|(id, _)| *id)
        .collect();
    for id in expired {
        if let Some(pending_call) = pending.remove(&id) {
            connection.forget_request(id);
            let message = "Home Assistant did not answer".to_owned();
            match pending_call {
                PendingCall::MediaQuery {
                    entity_id,
                    generation,
                    ..
                } => {
                    emit(
                        events,
                        RuntimeEvent::MediaQueryError {
                            entity_id,
                            generation,
                            message,
                        },
                    )?;
                }
                PendingCall::Action { entity_id, .. } => {
                    let _ = core.acknowledge(
                        &entity_id,
                        ActionAcknowledgement::Rejected {
                            reason: message.clone(),
                        },
                    );
                    emit(events, RuntimeEvent::ActionError { entity_id, message })?;
                    emit(events, RuntimeEvent::Dashboard(core.dashboard().clone()))?;
                }
            }
        }
    }
    Ok(())
}

fn dispatch_command(
    command: RuntimeCommand,
    core: &mut AppCore,
    connection: &mut Connection,
    events: &SyncSender<RuntimeEvent>,
    pending_calls: &mut PendingCalls,
) -> Result<(), ClientError> {
    match command {
        RuntimeCommand::Tap(entity_id) => {
            dispatch_tap(&entity_id, core, connection, events, pending_calls)
        }
        RuntimeCommand::Action { entity_id, action } => {
            dispatch_action(&entity_id, &action, core, connection, events, pending_calls)
        }
        RuntimeCommand::MediaQuery {
            entity_id,
            action,
            generation,
        } => dispatch_media_query(
            &entity_id,
            &action,
            generation,
            core,
            connection,
            events,
            pending_calls,
        ),
        RuntimeCommand::FetchImage { .. }
        | RuntimeCommand::NotificationResult(_)
        | RuntimeCommand::SettingsApplied(_)
        | RuntimeCommand::Stop => Ok(()),
    }
}

fn dispatch_tap(
    entity_id: &str,
    core: &mut AppCore,
    connection: &mut Connection,
    events: &SyncSender<RuntimeEvent>,
    pending_calls: &mut PendingCalls,
) -> Result<(), ClientError> {
    if let Ok(tap) = core.primary_tap(entity_id) {
        send_tap(tap, core, connection, events, pending_calls)?;
    }
    Ok(())
}

fn dispatch_action(
    entity_id: &str,
    action: &DetailAction,
    core: &mut AppCore,
    connection: &mut Connection,
    events: &SyncSender<RuntimeEvent>,
    pending_calls: &mut PendingCalls,
) -> Result<(), ClientError> {
    if matches!(action, DetailAction::Entity { key, .. } if matches!(key.as_str(), "media_browse" | "media_search"))
    {
        return emit(
            events,
            RuntimeEvent::ActionError {
                entity_id: entity_id.to_owned(),
                message: "Media queries require a query generation".to_owned(),
            },
        );
    }
    match core.request_action(entity_id, action) {
        Ok(tap) => send_tap(tap, core, connection, events, pending_calls)?,
        Err(error) => emit(
            events,
            RuntimeEvent::ActionError {
                entity_id: entity_id.into(),
                message: error.to_string(),
            },
        )?,
    }
    Ok(())
}

fn dispatch_media_query(
    entity_id: &str,
    action: &DetailAction,
    generation: i32,
    core: &mut AppCore,
    connection: &mut Connection,
    events: &SyncSender<RuntimeEvent>,
    pending_calls: &mut PendingCalls,
) -> Result<(), ClientError> {
    if !matches!(action, DetailAction::Entity { key, .. } if matches!(key.as_str(), "media_browse" | "media_search"))
    {
        return emit(
            events,
            RuntimeEvent::MediaQueryError {
                entity_id: entity_id.to_owned(),
                generation,
                message: "Unsupported media query".into(),
            },
        );
    }
    match core.request_action(entity_id, action) {
        Ok(tap) => send_media_query(tap, generation, connection, events, pending_calls)?,
        Err(error) => emit(
            events,
            RuntimeEvent::MediaQueryError {
                entity_id: entity_id.to_owned(),
                generation,
                message: error.to_string(),
            },
        )?,
    }
    Ok(())
}

fn send_tap(
    tap: PrimaryTap,
    core: &mut AppCore,
    connection: &mut Connection,
    events: &SyncSender<RuntimeEvent>,
    pending_calls: &mut PendingCalls,
) -> Result<(), ClientError> {
    let Some((entity_id, call)) = tap.into_call() else {
        return Ok(());
    };
    emit(events, RuntimeEvent::Dashboard(core.dashboard().clone()))?;
    match connection.send_request(call.payload(&entity_id)) {
        Ok(id) => {
            pending_calls.insert(
                id,
                PendingCall::Action {
                    entity_id,
                    response_required: call.response_required(),
                    sent: Instant::now(),
                },
            );
        }
        Err(error) => {
            let _ = core.acknowledge(
                &entity_id,
                ActionAcknowledgement::Rejected {
                    reason: error.to_string(),
                },
            );
            emit(events, RuntimeEvent::Dashboard(core.dashboard().clone()))?;
            if error != ClientError::Limit {
                return Err(error);
            }
        }
    }
    Ok(())
}

fn send_media_query(
    tap: PrimaryTap,
    generation: i32,
    connection: &mut Connection,
    events: &SyncSender<RuntimeEvent>,
    pending_calls: &mut PendingCalls,
) -> Result<(), ClientError> {
    let Some((entity_id, call)) = tap.into_call() else {
        return Ok(());
    };
    if !call.is_media_query() || !call.response_required() {
        return emit(
            events,
            RuntimeEvent::MediaQueryError {
                entity_id,
                generation,
                message: "Invalid media query action".to_owned(),
            },
        );
    }
    match connection.send_request(call.payload(&entity_id)) {
        Ok(id) => {
            pending_calls.insert(
                id,
                PendingCall::MediaQuery {
                    entity_id,
                    generation,
                    response_required: call.response_required(),
                    sent: Instant::now(),
                },
            );
        }
        Err(error) => {
            emit(
                events,
                RuntimeEvent::MediaQueryError {
                    entity_id,
                    generation,
                    message: error.to_string(),
                },
            )?;
            if error != ClientError::Limit {
                return Err(error);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/support/runtime_tests.rs"]
mod tests;

#[cfg(test)]
mod live_tests {
    use njorun_app_core::{live::Backlight, settings::Settings};

    use super::Live;

    #[test]
    fn the_display_follows_the_brightness_setting_not_the_live_state() {
        let mut settings = Settings {
            brightness: 70,
            ..Settings::default()
        };
        let mut live = Live::new(&settings, "http://ha.local:8123");
        assert_eq!(live.backlight, Backlight::from_setting(70));
        live.backlight = live.backlight.after(false, Some(10));
        assert_eq!(live.telemetry().backlight.brightness, 10);
        assert_eq!(
            settings.brightness, 70,
            "a backlight command writes no setting"
        );
        settings.brightness = 55;
        live.fall_back(&settings);
        assert_eq!(live.backlight, Backlight::from_setting(55));
        assert!(live.telemetry().message().is_some());
    }
}
