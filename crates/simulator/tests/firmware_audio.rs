//! Exercise the real firmware audio worker with a bounded fake I2S sink.
#![allow(clippy::chunks_exact_to_as_chunks, clippy::needless_pass_by_ref_mut)]

use njorun_app_core::notifications::audio::AudioAction;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
#[allow(clippy::redundant_pub_crate)] // Preserve the board modules’ parent-only API.
#[allow(dead_code)] // The firmware module also exposes live-audio paths not exercised here.
#[allow(clippy::all, clippy::pedantic, clippy::nursery)]
#[path = "../../../experiments/p4-build/src/audio.rs"]
mod audio;
#[allow(clippy::all, clippy::pedantic, clippy::nursery)]
#[path = "../../../experiments/p4-build/src/audio_transport.rs"]
mod audio_transport;
#[allow(clippy::redundant_pub_crate)] // Preserve the board modules’ parent-only API.
#[path = "../../../experiments/p4-build/src/sound_store.rs"]
#[allow(dead_code)] // Storage itself is qualified in firmware_sound_store.
mod sound_store;

#[allow(clippy::unnecessary_wraps)] // Match the fallible hardware API.
mod board {
    use super::{AtomicUsize, Ordering};
    use njorun_app_core::live::AudioActivity;

    pub static WRITES: AtomicUsize = AtomicUsize::new(0);
    pub static ENDS: AtomicUsize = AtomicUsize::new(0);

    #[derive(Clone, Copy)]
    pub struct AudioStatus {
        pub input_enabled: bool,
        pub output_enabled: bool,
        pub output_muted: bool,
        pub output_volume: u8,
    }

    pub const fn audio_status() -> Option<AudioStatus> {
        Some(AudioStatus {
            input_enabled: false,
            output_enabled: false,
            output_muted: true,
            output_volume: 60,
        })
    }
    pub fn audio_output_volume(volume: u8) -> Result<(), i32> {
        assert!(volume <= 100);
        Ok(())
    }
    pub fn audio_output_enable(enabled: bool) -> Result<(), i32> {
        if !enabled {
            ENDS.fetch_add(1, Ordering::AcqRel);
        }
        Ok(())
    }
    pub const fn audio_output_mute(_muted: bool) -> Result<(), i32> {
        Ok(())
    }
    pub const fn audio_input_enable(_enabled: bool) -> Result<(), i32> {
        Ok(())
    }
    pub const fn audio_input_gain(_gain_db: i8) -> Result<(), i32> {
        Ok(())
    }
    pub const fn audio_activity(_activity: AudioActivity) -> Result<(), i32> {
        Ok(())
    }
    pub const fn audio_output_flush() -> Result<(), i32> {
        Ok(())
    }
    pub fn audio_write(pcm: &mut [i16], _timeout_ms: u32) -> Result<usize, i32> {
        assert!(pcm.len() <= 640 && pcm.len().is_multiple_of(2));
        assert!(pcm.chunks_exact(2).all(|frame| frame[0] == frame[1]));
        WRITES.fetch_add(1, Ordering::AcqRel);
        std::thread::sleep(std::time::Duration::from_millis(2));
        Ok(pcm.len())
    }
    pub fn audio_read(pcm: &mut [i16], _timeout_ms: u32) -> Result<usize, i32> {
        pcm.fill(0);
        Ok(pcm.len())
    }
}

fn wait(condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !condition() {
        assert!(Instant::now() < deadline, "audio worker did not complete");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn worker_expands_mono_and_cancels_without_blocking_the_ui() {
    let player = audio::Controller::start().unwrap();
    assert!(audio::available());
    player.apply(AudioAction::Play {
        sound: "alarm".into(),
        volume: 35,
    });
    assert!(player.busy());
    wait(|| board::WRITES.load(Ordering::Acquire) > 0);
    let now = Instant::now();
    player.apply(AudioAction::Stop);
    assert!(now.elapsed() < Duration::from_millis(50));
    wait(|| !player.busy());
    assert!(board::ENDS.load(Ordering::Acquire) > 0);
    for sound in ["chime", "success", "warning", "error", "alarm"] {
        let before = board::WRITES.load(Ordering::Acquire);
        let started = Instant::now();
        player.apply(AudioAction::Play {
            sound: sound.into(),
            volume: 50,
        });
        wait(|| !player.busy());
        assert!(
            board::WRITES.load(Ordering::Acquire) > before,
            "{sound} did not reach the audio sink"
        );
        assert!(
            started.elapsed() >= Duration::from_millis(144),
            "natural completion must drain queued I2S samples before muting"
        );
    }
    // An unreadable custom asset must release busy, never enqueue a retry loop.
    player.apply(AudioAction::Play {
        sound: "custom:absent".into(),
        volume: 50,
    });
    wait(|| !player.busy());
    drop(player);
    wait(|| !audio::available());
}
