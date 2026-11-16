//! D1001 audio worker, local signals and focus enforcement.

use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::Duration;

use njorun_app_core::audio::{AudioFocus, AudioSession, AudioSource, FocusChange};
use njorun_app_core::live::{AudioAction, AudioActivity, AudioStreamMode};

use crate::{audio_transport, board};

const SAMPLE_RATE: u32 = 16_000;
const BLOCK_FRAMES: usize = 320;
const BLOCK_SAMPLES: usize = BLOCK_FRAMES * 2;
const BLOCK_TIMEOUT_MS: u32 = 40;
const WORKER_STACK_BYTES: usize = 24 * 1024;
const STREAM_SOCKET_TIMEOUT: Duration = Duration::from_millis(2);
const STREAM_PACKET_BYTES: usize = 1_320;

#[derive(Debug)]
struct Request {
    command_id: String,
    action: AudioAction,
}

#[derive(Debug)]
pub(crate) struct ResultEvent {
    pub command_id: String,
    pub ok: bool,
}

pub(crate) struct Controller {
    requests: Sender<Request>,
    results: Receiver<ResultEvent>,
}

impl Controller {
    pub(crate) fn start() -> Result<Self, String> {
        let status = board::audio_status().ok_or("D1001 audio is unavailable")?;
        let (request_sender, requests) = channel();
        let (result_sender, results) = channel();
        std::thread::Builder::new()
            .name("audio".to_owned())
            .stack_size(WORKER_STACK_BYTES)
            .spawn(move || worker(requests, result_sender, status))
            .map_err(|error| error.to_string())?;
        Ok(Self {
            requests: request_sender,
            results,
        })
    }

    pub(crate) fn execute(&self, command_id: &str, action: AudioAction) -> Result<(), String> {
        self.requests
            .send(Request {
                command_id: command_id.to_owned(),
                action,
            })
            .map_err(|_| "audio worker stopped".to_owned())
    }

    pub(crate) fn try_result(&self) -> Result<ResultEvent, TryRecvError> {
        self.results.try_recv()
    }
}

#[derive(Clone, Copy)]
struct DesiredOutput {
    enabled: bool,
    muted: bool,
    volume: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SignalKind {
    Doorbell,
    Emergency,
}

struct Signal {
    session_id: String,
    kind: SignalKind,
    volume: u8,
    frame: u32,
    phase: u32,
}

struct Stream {
    session_id: String,
    mode: AudioStreamMode,
    socket: UdpSocket,
    key: [u8; 32],
    tx_sequence: u32,
    rx_sequence: Option<u32>,
}

impl Stream {
    const fn activity(&self) -> AudioActivity {
        match self.mode {
            AudioStreamMode::Media => AudioActivity::Media,
            AudioStreamMode::Announcement => AudioActivity::Assist,
            AudioStreamMode::Assist => AudioActivity::Assist,
            AudioStreamMode::Intercom => AudioActivity::Intercom,
        }
    }
}

impl Signal {
    const fn activity(&self) -> AudioActivity {
        match self.kind {
            SignalKind::Doorbell => AudioActivity::Doorbell,
            SignalKind::Emergency => AudioActivity::Emergency,
        }
    }

    fn fill(&mut self, samples: &mut [i16; BLOCK_SAMPLES]) -> bool {
        for stereo in samples.chunks_exact_mut(2) {
            let frequency: u32 = match self.kind {
                SignalKind::Doorbell => match self.frame {
                    0..3_200 => 660,
                    3_200..4_480 => 0,
                    4_480..8_640 => 880,
                    _ => return false,
                },
                SignalKind::Emergency => {
                    let cycle = self.frame % 64_000;
                    if cycle < 8_000
                        || (16_000..24_000).contains(&cycle)
                        || (32_000..40_000).contains(&cycle)
                    {
                        950
                    } else {
                        0
                    }
                }
            };
            let sample = if frequency == 0 {
                0
            } else {
                self.phase = self.phase.wrapping_add(
                    u32::try_from((u64::from(frequency) << 32) / u64::from(SAMPLE_RATE))
                        .unwrap_or_default(),
                );
                triangle(self.phase)
            };
            stereo[0] = sample;
            stereo[1] = sample;
            self.frame = self.frame.wrapping_add(1);
        }
        true
    }
}

fn triangle(phase: u32) -> i16 {
    let position = i32::from(u16::try_from(phase >> 16).unwrap_or_default());
    let centered = if position < 32_768 {
        position - 16_384
    } else {
        49_151 - position
    };
    i16::try_from(centered * 3 / 4).unwrap_or_default()
}

fn activity(source: AudioSource) -> AudioActivity {
    match source {
        AudioSource::Media => AudioActivity::Media,
        AudioSource::Assist => AudioActivity::Assist,
        AudioSource::Doorbell => AudioActivity::Doorbell,
        AudioSource::Intercom => AudioActivity::Intercom,
        AudioSource::Emergency => AudioActivity::Emergency,
    }
}

fn restore_output(desired: DesiredOutput) -> bool {
    board::audio_output_volume(desired.volume).is_ok()
        && board::audio_output_enable(desired.enabled).is_ok()
        && board::audio_output_mute(desired.muted).is_ok()
}

fn stop_signal(signal: &mut Option<Signal>, focus: &mut AudioFocus, desired: DesiredOutput) {
    let Some(stopped) = signal.take() else {
        return;
    };
    let _ = focus.release(&stopped.session_id);
    let next = focus
        .active()
        .map_or(AudioActivity::Idle, |item| activity(item.source));
    let _ = board::audio_activity(next);
    let _ = restore_output(desired);
}

fn end_stream(active: &Stream) {
    if let Some(packet) =
        audio_transport::encode(audio_transport::END, active.tx_sequence, &[], &active.key)
    {
        let _ = active.socket.send(&packet);
    }
}

fn start_signal(
    request: &Request,
    kind: SignalKind,
    volume: u8,
    signal: &mut Option<Signal>,
    stream: &Option<Stream>,
    focus: &mut AudioFocus,
    desired: DesiredOutput,
) -> bool {
    let source = match kind {
        SignalKind::Doorbell => AudioSource::Doorbell,
        SignalKind::Emergency => AudioSource::Emergency,
    };
    let Some(session) = AudioSession::new(request.command_id.clone(), source) else {
        return false;
    };
    let preempted = match focus.request(session) {
        FocusChange::Started => None,
        FocusChange::Preempted { stopped } => Some(stopped),
        FocusChange::Rejected { .. } | FocusChange::Duplicate => return false,
    };
    let started = Signal {
        session_id: request.command_id.clone(),
        kind,
        volume,
        frame: 0,
        phase: 0,
    };
    let configured = board::audio_output_volume(volume).is_ok()
        && board::audio_output_enable(true).is_ok()
        && board::audio_output_mute(false).is_ok()
        && board::audio_activity(started.activity()).is_ok();
    if configured {
        *signal = Some(started);
    }
    if !configured {
        let _ = focus.rollback_start(&request.command_id, preempted);
        let next = focus
            .active()
            .map_or(AudioActivity::Idle, |item| activity(item.source));
        let _ = board::audio_activity(next);
        if let Some(previous) = signal.as_ref() {
            let _ = board::audio_output_volume(previous.volume);
            let _ = board::audio_output_enable(true);
            let _ = board::audio_output_mute(false);
        } else if stream.is_some() {
            let _ = restore_output(desired);
        } else {
            let _ = board::audio_output_mute(true);
            let _ = board::audio_output_enable(false);
        }
    }
    configured
}

fn stream_socket(host: &str, port: u16) -> Result<UdpSocket, ()> {
    let remote = (host, port)
        .to_socket_addrs()
        .map_err(|_| ())?
        .next()
        .ok_or(())?;
    let local = match remote.ip() {
        IpAddr::V4(_) => SocketAddr::from(([0, 0, 0, 0], 0)),
        IpAddr::V6(_) => SocketAddr::from(([0_u16; 8], 0)),
    };
    let socket = UdpSocket::bind(local).map_err(|_| ())?;
    socket.connect(remote).map_err(|_| ())?;
    socket
        .set_read_timeout(Some(STREAM_SOCKET_TIMEOUT))
        .map_err(|_| ())?;
    socket
        .set_write_timeout(Some(STREAM_SOCKET_TIMEOUT))
        .map_err(|_| ())?;
    Ok(socket)
}

fn start_stream(
    request: &Request,
    host: &str,
    port: u16,
    key: [u8; 32],
    mode: AudioStreamMode,
    signal: &Option<Signal>,
    stream: &mut Option<Stream>,
    focus: &mut AudioFocus,
    desired: DesiredOutput,
    desired_input: bool,
) -> bool {
    if matches!(mode, AudioStreamMode::Assist | AudioStreamMode::Intercom) && !desired_input {
        return false;
    }
    let source = match mode {
        AudioStreamMode::Media => AudioSource::Media,
        AudioStreamMode::Announcement => AudioSource::Assist,
        AudioStreamMode::Assist => AudioSource::Assist,
        AudioStreamMode::Intercom => AudioSource::Intercom,
    };
    let Some(session) = AudioSession::new(request.command_id.clone(), source) else {
        return false;
    };
    let preempted = match focus.request(session) {
        FocusChange::Started => None,
        FocusChange::Preempted { stopped } => Some(stopped),
        FocusChange::Rejected { .. } | FocusChange::Duplicate => return false,
    };
    let configured = (|| {
        let socket = stream_socket(host, port)?;
        board::audio_input_enable(matches!(
            mode,
            AudioStreamMode::Assist | AudioStreamMode::Intercom
        ))
        .map_err(|_| ())?;
        board::audio_output_volume(desired.volume).map_err(|_| ())?;
        board::audio_output_enable(true).map_err(|_| ())?;
        board::audio_output_mute(desired.muted).map_err(|_| ())?;
        let mut started = Stream {
            session_id: request.command_id.clone(),
            mode,
            socket,
            key,
            tx_sequence: 0,
            rx_sequence: None,
        };
        let hello = audio_transport::encode(
            audio_transport::HELLO,
            started.tx_sequence,
            &[],
            &started.key,
        )
        .ok_or(())?;
        started.socket.send(&hello).map_err(|_| ())?;
        started.tx_sequence = started.tx_sequence.wrapping_add(1);
        board::audio_activity(started.activity()).map_err(|_| ())?;
        if let Some(previous) = stream.replace(started) {
            end_stream(&previous);
            let _ = focus.discard_suspended(&previous.session_id);
        }
        Ok::<(), ()>(())
    })()
    .is_ok();
    if !configured {
        let _ = focus.rollback_start(&request.command_id, preempted);
        let input_enabled = stream.as_ref().is_some_and(|previous| {
            matches!(
                previous.mode,
                AudioStreamMode::Assist | AudioStreamMode::Intercom
            )
        }) || desired_input;
        let _ = board::audio_input_enable(input_enabled);
        if let Some(previous) = signal.as_ref() {
            let _ = board::audio_output_volume(previous.volume);
            let _ = board::audio_output_enable(true);
            let _ = board::audio_output_mute(false);
        } else {
            let _ = restore_output(desired);
        }
        let next = focus
            .active()
            .map_or(AudioActivity::Idle, |item| activity(item.source));
        let _ = board::audio_activity(next);
    }
    configured
}

fn stop_stream(
    stream: &mut Option<Stream>,
    focus: &mut AudioFocus,
    desired: DesiredOutput,
    desired_input: bool,
) {
    let Some(ended) = stream.take() else {
        return;
    };
    end_stream(&ended);
    if ended.mode == AudioStreamMode::Media {
        if let Err(error) = board::audio_output_flush() {
            log::warn!(target: "audio", "could not clear speaker queue: {error}");
        }
    }
    let _ = focus.release(&ended.session_id);
    let _ = board::audio_input_enable(desired_input);
    let _ = restore_output(desired);
    let next = focus
        .active()
        .map_or(AudioActivity::Idle, |item| activity(item.source));
    let _ = board::audio_activity(next);
}

fn process_stream(active: &mut Stream) -> bool {
    if matches!(
        active.mode,
        AudioStreamMode::Assist | AudioStreamMode::Intercom
    ) {
        let mut captured = [0_i16; BLOCK_SAMPLES];
        let read = match board::audio_read(&mut captured, BLOCK_TIMEOUT_MS) {
            Ok(samples) => samples,
            Err(error) => {
                log::warn!(target: "audio", "microphone read failed: {error}");
                return false;
            }
        };
        let mut mono = [0_u8; audio_transport::PCM_BYTES_PER_FRAME];
        let frames = (read / 2).min(mono.len() / 2);
        for (output, input) in mono
            .chunks_exact_mut(2)
            .zip(captured.chunks_exact(2))
            .take(frames)
        {
            output.copy_from_slice(&input[0].to_le_bytes());
        }
        let Some(packet) = audio_transport::encode(
            audio_transport::UPLINK_PCM,
            active.tx_sequence,
            &mono[..frames * 2],
            &active.key,
        ) else {
            return false;
        };
        if let Err(error) = active.socket.send(&packet) {
            log::warn!(target: "audio", "microphone stream send failed: {error}");
            return false;
        }
        active.tx_sequence = active.tx_sequence.wrapping_add(1);
    }

    let mut packet = [0_u8; STREAM_PACKET_BYTES];
    match active.socket.recv(&mut packet) {
        Ok(length) => {
            if audio_transport::decode(
                audio_transport::END,
                &packet[..length],
                &active.key,
                active.rx_sequence,
            )
            .is_some()
            {
                return false;
            }
            let Some((sequence, payload)) = audio_transport::decode(
                audio_transport::DOWNLINK_PCM,
                &packet[..length],
                &active.key,
                active.rx_sequence,
            ) else {
                return true;
            };
            if payload.is_empty() || payload.len() % 2 != 0 {
                return true;
            }
            let first_block = active.rx_sequence.replace(sequence).is_none();
            let mut playback = [0_i16; BLOCK_SAMPLES];
            let frames = (payload.len() / 2).min(BLOCK_FRAMES);
            for (output, input) in playback
                .chunks_exact_mut(2)
                .zip(payload.chunks_exact(2))
                .take(frames)
            {
                let sample = i16::from_le_bytes([input[0], input[1]]);
                output[0] = sample;
                output[1] = sample;
            }
            match board::audio_write(&mut playback[..frames * 2], BLOCK_TIMEOUT_MS) {
                Ok(samples) if samples == frames * 2 => {
                    if first_block {
                        log::info!(target: "audio", "first PCM block queued for {:?}", active.mode);
                    }
                    true
                }
                result => {
                    log::warn!(target: "audio", "speaker write failed: {result:?}");
                    false
                }
            }
        }
        Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => true,
        Err(error) => {
            log::warn!(target: "audio", "stream receive failed: {error}");
            false
        }
    }
}

fn handle(
    request: &Request,
    desired: &mut DesiredOutput,
    desired_input: &mut bool,
    signal: &mut Option<Signal>,
    stream: &mut Option<Stream>,
    focus: &mut AudioFocus,
) -> bool {
    match &request.action {
        AudioAction::SetOutput { enabled } => {
            desired.enabled = *enabled;
            signal.as_ref().is_some()
                || stream.as_ref().is_some()
                || board::audio_output_enable(*enabled).is_ok()
        }
        AudioAction::SetVolume { percent } => {
            desired.volume = *percent;
            signal.as_ref().is_some() || board::audio_output_volume(*percent).is_ok()
        }
        AudioAction::SetMuted { muted } => {
            desired.muted = *muted;
            signal.as_ref().is_some() || board::audio_output_mute(*muted).is_ok()
        }
        AudioAction::SetInput { enabled } => {
            *desired_input = *enabled;
            stream.as_ref().is_some() || board::audio_input_enable(*enabled).is_ok()
        }
        AudioAction::SetInputGain { gain_db } => board::audio_input_gain(*gain_db).is_ok(),
        AudioAction::Doorbell { volume } => {
            let started = start_signal(
                request,
                SignalKind::Doorbell,
                *volume,
                signal,
                stream,
                focus,
                *desired,
            );
            if started {
                if let Some(preempted) = stream.take() {
                    let _ = board::audio_input_enable(*desired_input);
                    end_stream(&preempted);
                    let _ = focus.discard_suspended(&preempted.session_id);
                }
            }
            started
        }
        AudioAction::EmergencyStart { volume } => {
            let started = start_signal(
                request,
                SignalKind::Emergency,
                *volume,
                signal,
                stream,
                focus,
                *desired,
            );
            if started {
                if let Some(preempted) = stream.take() {
                    let _ = board::audio_input_enable(*desired_input);
                    end_stream(&preempted);
                    let _ = focus.discard_suspended(&preempted.session_id);
                }
            }
            started
        }
        AudioAction::Stop => {
            if signal.is_some() {
                stop_signal(signal, focus, *desired);
            } else {
                stop_stream(stream, focus, *desired, *desired_input);
            }
            true
        }
        AudioAction::EmergencyStop => {
            if signal
                .as_ref()
                .is_some_and(|item| item.kind == SignalKind::Emergency)
            {
                stop_signal(signal, focus, *desired);
                true
            } else {
                false
            }
        }
        AudioAction::StreamStart {
            host,
            port,
            key,
            mode,
        } => {
            let started = start_stream(
                request,
                host,
                *port,
                *key,
                *mode,
                signal,
                stream,
                focus,
                *desired,
                *desired_input,
            );
            if started {
                signal.take();
            }
            started
        }
        AudioAction::StreamStop => {
            stop_stream(stream, focus, *desired, *desired_input);
            true
        }
    }
}

fn worker(requests: Receiver<Request>, results: Sender<ResultEvent>, status: board::AudioStatus) {
    let mut desired = DesiredOutput {
        enabled: status.output_enabled,
        muted: status.output_muted,
        volume: status.output_volume,
    };
    let mut desired_input = status.input_enabled;
    let mut focus = AudioFocus::default();
    let mut signal: Option<Signal> = None;
    let mut stream: Option<Stream> = None;
    let mut samples = [0_i16; BLOCK_SAMPLES];

    loop {
        loop {
            match requests.try_recv() {
                Ok(request) => {
                    let ok = handle(
                        &request,
                        &mut desired,
                        &mut desired_input,
                        &mut signal,
                        &mut stream,
                        &mut focus,
                    );
                    if results
                        .send(ResultEvent {
                            command_id: request.command_id,
                            ok,
                        })
                        .is_err()
                    {
                        stop_signal(&mut signal, &mut focus, desired);
                        stop_stream(&mut stream, &mut focus, desired, desired_input);
                        return;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    stop_signal(&mut signal, &mut focus, desired);
                    stop_stream(&mut stream, &mut focus, desired, desired_input);
                    return;
                }
            }
        }

        if let Some(active) = stream.as_mut() {
            if !process_stream(active) {
                stop_stream(&mut stream, &mut focus, desired, desired_input);
            }
            continue;
        }

        let Some(active) = signal.as_mut() else {
            match requests.recv_timeout(Duration::from_millis(100)) {
                Ok(request) => {
                    let ok = handle(
                        &request,
                        &mut desired,
                        &mut desired_input,
                        &mut signal,
                        &mut stream,
                        &mut focus,
                    );
                    if results
                        .send(ResultEvent {
                            command_id: request.command_id,
                            ok,
                        })
                        .is_err()
                    {
                        stop_signal(&mut signal, &mut focus, desired);
                        stop_stream(&mut stream, &mut focus, desired, desired_input);
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    stop_signal(&mut signal, &mut focus, desired);
                    stop_stream(&mut stream, &mut focus, desired, desired_input);
                    return;
                }
            }
            continue;
        };

        if !active.fill(&mut samples) {
            stop_signal(&mut signal, &mut focus, desired);
            continue;
        }
        match board::audio_write(&mut samples, BLOCK_TIMEOUT_MS) {
            Ok(written) if written == samples.len() => {}
            Ok(_) | Err(_) => {
                log::error!(target: "audio", "local signal write failed");
                stop_signal(&mut signal, &mut focus, desired);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{triangle, Signal, SignalKind, BLOCK_SAMPLES};

    #[test]
    fn triangle_is_bounded_and_not_silent() {
        let values = (0..64)
            .map(|index| triangle(index << 26))
            .collect::<Vec<_>>();
        assert!(values.iter().any(|sample| *sample > 8_000));
        assert!(values.iter().any(|sample| *sample < -8_000));
        assert!(values.iter().all(|sample| sample.unsigned_abs() <= 12_288));
    }

    #[test]
    fn doorbell_is_finite_and_emergency_loops() {
        let mut buffer = [0_i16; BLOCK_SAMPLES];
        let mut doorbell = Signal {
            session_id: "door".into(),
            kind: SignalKind::Doorbell,
            volume: 80,
            frame: 0,
            phase: 0,
        };
        let mut blocks = 0;
        while doorbell.fill(&mut buffer) {
            blocks += 1;
        }
        assert!((27..=28).contains(&blocks));

        let mut emergency = Signal {
            session_id: "fire".into(),
            kind: SignalKind::Emergency,
            volume: 100,
            frame: 0,
            phase: 0,
        };
        for _ in 0..1_000 {
            assert!(emergency.fill(&mut buffer));
        }
    }
}
