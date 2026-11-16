//! Exercise the real firmware audio worker with a bounded fake I2S sink.
use njorun_app_core::notifications::audio::AudioAction;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
#[allow(clippy::redundant_pub_crate)] // Preserve the board modules’ parent-only API.
#[path = "../../../experiments/p4-build/src/audio.rs"]
mod audio;
#[allow(clippy::redundant_pub_crate)] // Preserve the board modules’ parent-only API.
#[path = "../../../experiments/p4-build/src/sound_store.rs"]
#[allow(dead_code)] // Storage itself is qualified in firmware_sound_store.
mod sound_store;

#[allow(clippy::unnecessary_wraps)] // Match the fallible hardware API.
mod board {
    use super::{AtomicUsize, Ordering};
    pub static WRITES: AtomicUsize = AtomicUsize::new(0);
    pub static ENDS: AtomicUsize = AtomicUsize::new(0);
    pub const fn audio_init() -> Result<(), i32> {
        Ok(())
    }
    pub fn audio_begin(volume: u8) -> Result<(), i32> {
        assert!(volume <= 100);
        Ok(())
    }
    pub fn audio_end() -> Result<(), i32> {
        ENDS.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
    pub fn audio_write(pcm: &[u8]) -> Result<(), i32> {
        assert!(pcm.len() <= 2048 && pcm.len().is_multiple_of(4));
        assert!(
            pcm.as_chunks::<4>()
                .0
                .iter()
                .all(|frame| frame[..2] == frame[2..])
        );
        WRITES.fetch_add(1, Ordering::AcqRel);
        std::thread::sleep(std::time::Duration::from_millis(2));
        Ok(())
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
    let player = audio::Player::start().unwrap();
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
        assert!(board::WRITES.load(Ordering::Acquire) > before);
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
