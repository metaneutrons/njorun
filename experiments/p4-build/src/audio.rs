//! Bounded asynchronous speaker worker. Only this thread calls the playback board API.

use super::{board, sound_store};
use njorun_app_core::notifications::audio::AudioAction;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, Ordering},
    mpsc::{SyncSender, sync_channel},
};

pub(super) const ASSET_ROOT: &str = "/assets/v1";
static AVAILABLE: AtomicBool = AtomicBool::new(false);

struct Request {
    generation: u32,
    sound: String,
    volume: u8,
}
struct State {
    pending: Mutex<Option<Request>>,
    generation: AtomicU32,
    busy: AtomicBool,
}

pub(super) struct Player {
    state: Arc<State>,
    wake: SyncSender<()>,
}

pub(super) fn available() -> bool {
    AVAILABLE.load(Ordering::Acquire)
}

impl Player {
    /// Probe/configure the codec before camera workers can change expander rails.
    pub(super) fn start() -> Result<Self, String> {
        board::audio_init().map_err(|code| format!("audio initialization failed: {code}"))?;
        let state = Arc::new(State {
            pending: Mutex::new(None),
            generation: AtomicU32::new(0),
            busy: AtomicBool::new(false),
        });
        let worker = Arc::clone(&state);
        let (wake, events) = sync_channel(1);
        std::thread::Builder::new()
            .name("notification-audio".into())
            .stack_size(16 * 1024)
            .spawn(move || {
                while events.recv().is_ok() {
                    loop {
                        let request = {
                            let mut pending = worker
                                .pending
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            if pending.is_none() {
                                worker.busy.store(false, Ordering::Release);
                            }
                            pending.take()
                        };
                        let Some(request) = request else {
                            break;
                        };
                        if let Err(error) = play(&worker, &request) {
                            log::warn!(target:"audio", "{error}");
                        }
                        // A newer request owns busy until it is consumed on the next iteration.
                        let pending = worker
                            .pending
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if pending.is_none() {
                            worker.busy.store(false, Ordering::Release);
                        }
                    }
                }
                let _ = board::audio_end();
                worker.busy.store(false, Ordering::Release);
                AVAILABLE.store(false, Ordering::Release);
            })
            .map_err(|error| error.to_string())?;
        AVAILABLE.store(true, Ordering::Release);
        Ok(Self { state, wake })
    }

    pub(super) fn busy(&self) -> bool {
        self.state.busy.load(Ordering::Acquire)
    }

    pub(super) fn apply(&self, action: AudioAction) {
        if action == AudioAction::None {
            return;
        }
        let mut pending = self
            .state
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let generation = self
            .state
            .generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        match action {
            AudioAction::Play { sound, volume } => {
                self.state.busy.store(true, Ordering::Release);
                *pending = Some(Request {
                    generation,
                    sound,
                    volume,
                });
            }
            AudioAction::Stop => {
                *pending = None;
            }
            AudioAction::None => {}
        }
        drop(pending);
        let _ = self.wake.try_send(());
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.apply(AudioAction::Stop);
    }
}

fn builtin(id: &str) -> Option<&'static [u8]> {
    match id {
        "chime" => Some(include_bytes!("../../../assets/audio/chime.pcm")),
        "success" => Some(include_bytes!("../../../assets/audio/success.pcm")),
        "warning" => Some(include_bytes!("../../../assets/audio/warning.pcm")),
        "error" => Some(include_bytes!("../../../assets/audio/error.pcm")),
        "alarm" => Some(include_bytes!("../../../assets/audio/alarm.pcm")),
        _ => None,
    }
}

fn play(state: &State, request: &Request) -> Result<(), String> {
    let custom;
    let pcm = if let Some(pcm) = builtin(&request.sound) {
        pcm
    } else {
        let id = request
            .sound
            .strip_prefix("custom:")
            .ok_or("unknown sound")?;
        custom = sound_store::read_sound(std::path::Path::new(ASSET_ROOT), id)
            .map_err(|error| error.to_string())?;
        &custom
    };
    if state.generation.load(Ordering::Acquire) != request.generation {
        return Ok(());
    }
    if let Err(code) = board::audio_begin(request.volume) {
        let _ = board::audio_end();
        return Err(format!("speaker start failed: {code}"));
    }
    let result = (|| {
        let mut stereo = [0_u8; 1024];
        for mono in pcm.chunks(512) {
            if state.generation.load(Ordering::Acquire) != request.generation {
                break;
            }
            // 256 mono frames become 1 KiB of stereo slots (16 ms). Stop/preemption is bounded.
            for (sample, frame) in mono
                .as_chunks::<2>()
                .0
                .iter()
                .zip(stereo.as_chunks_mut::<4>().0.iter_mut())
            {
                frame[..2].copy_from_slice(sample);
                frame[2..].copy_from_slice(sample);
            }
            board::audio_write(&stereo[..mono.len() * 2])
                .map_err(|code| format!("speaker write failed: {code}"))?;
        }
        // I2S writes enqueue samples. The board uses four DMA descriptors of 512 stereo
        // frames at 16 kHz (128 ms). Drain that bound plus one 16 ms chunk before muting,
        // checking cancellation throughout so Stop does not wait for natural completion.
        for _ in 0..9 {
            if state.generation.load(Ordering::Acquire) != request.generation {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        Ok(())
    })();
    let stopped = board::audio_end().map_err(|code| format!("speaker stop failed: {code}"));
    result.and(stopped)
}
