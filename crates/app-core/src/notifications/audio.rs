//! Validated notification audio profiles and a transport-independent playback scheduler.

use serde::{Deserialize, Serialize};

use super::{Entry, NotificationCenter, Origin, Severity};

const MIN_INTERVAL_S: u32 = 1;
const MAX_INTERVAL_S: u32 = 86_400;
const MAX_CUSTOM_SOUND_ID_BYTES: usize = 48;

/// Playback policy for one notification severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioMode {
    /// Never play notification audio.
    Mute,
    /// Play once for each unchanged notification.
    Once,
    /// Repeat after each interval until the notification is read.
    IntervalUntilRead,
}

/// Sound and repeat policy for one notification severity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioProfile {
    /// Playback policy.
    pub mode: AudioMode,
    /// Built-in sound ID or a `custom:<safe-id>` sound from the user's sound catalogue.
    pub sound: String,
    /// Output level from 0 (silent) through 100 (full level).
    pub volume: u8,
    /// Seconds between playback starts for `interval_until_read`.
    pub interval_s: u32,
}

impl AudioProfile {
    fn muted_for(sound: &str) -> Self {
        Self {
            mode: AudioMode::Mute,
            sound: sound.to_owned(),
            volume: 50,
            interval_s: 30,
        }
    }

    /// Whether this profile contains a supported mode, sound ID, volume, and interval.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        valid_sound(&self.sound)
            && self.volume <= 100
            && (MIN_INTERVAL_S..=MAX_INTERVAL_S).contains(&self.interval_s)
    }
}

impl Default for AudioProfile {
    fn default() -> Self {
        Self::muted_for("chime")
    }
}

/// Explicit Home Assistant audio settings for all notification severities.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioProfiles {
    /// Informational notices.
    pub info: AudioProfile,
    /// Successful outcomes.
    pub success: AudioProfile,
    /// Warnings.
    pub warning: AudioProfile,
    /// Errors.
    pub error: AudioProfile,
    /// Alarms.
    pub alarm: AudioProfile,
}

impl AudioProfiles {
    /// Returns the profile assigned to `severity`.
    #[must_use]
    pub const fn for_severity(&self, severity: Severity) -> &AudioProfile {
        match severity {
            Severity::Info => &self.info,
            Severity::Success => &self.success,
            Severity::Warning => &self.warning,
            Severity::Error => &self.error,
            Severity::Alarm => &self.alarm,
        }
    }

    /// Whether all five severity profiles satisfy the storage and playback bounds.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        [
            &self.info,
            &self.success,
            &self.warning,
            &self.error,
            &self.alarm,
        ]
        .into_iter()
        .all(AudioProfile::is_valid)
    }
}

impl Default for AudioProfiles {
    fn default() -> Self {
        Self {
            info: AudioProfile::muted_for("chime"),
            success: AudioProfile::muted_for("success"),
            warning: AudioProfile::muted_for("warning"),
            error: AudioProfile::muted_for("error"),
            alarm: AudioProfile::muted_for("alarm"),
        }
    }
}

fn valid_sound(sound: &str) -> bool {
    if ["chime", "success", "warning", "error", "alarm"].contains(&sound) {
        return true;
    }
    sound
        .strip_prefix("custom:")
        .is_some_and(valid_custom_sound_id)
}

fn valid_custom_sound_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_CUSTOM_SOUND_ID_BYTES
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// One action for the caller-owned physical sound player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioAction {
    /// Keep the current player state.
    None,
    /// Stop a clip that is no longer the active notification sound.
    Stop,
    /// Start one sound at the configured output level.
    Play { sound: String, volume: u8 },
}

#[derive(Clone, Debug)]
struct History {
    origin: Origin,
    id: String,
    notice: super::Notice,
    last_started_ms: Option<u64>,
}

#[derive(Clone, Debug)]
struct CurrentPlayback {
    origin: Origin,
    id: String,
    notice: super::Notice,
    stop_requested: bool,
}

/// Chooses one due sound at a time and tracks per-notice playback history.
#[derive(Debug, Default)]
pub struct AudioScheduler {
    history: Vec<History>,
    current: Option<CurrentPlayback>,
}

impl AudioScheduler {
    /// Chooses the highest-priority due unread notice or stops a stale/preempted clip.
    ///
    /// `playing` is the physical player's current state. The caller performs returned actions;
    /// a `Play` result updates scheduler history immediately so a delayed player response cannot
    /// enqueue duplicate clips. A `Stop` is repeated until the caller reports `playing = false`.
    #[must_use]
    pub fn tick(
        &mut self,
        center: &NotificationCenter,
        profiles: &AudioProfiles,
        now_ms: u64,
        playing: bool,
    ) -> AudioAction {
        self.reconcile_history(center, now_ms);

        if let Some(current) = &self.current
            && current.stop_requested
        {
            if playing {
                return AudioAction::Stop;
            }
            self.current = None;
        }

        if let Some(current) = &self.current {
            let active = center.entries().iter().any(|entry| {
                is_active_unread(entry, now_ms)
                    && same_notice(entry, current.origin, &current.id, &current.notice)
                    && profile_enabled(profiles.for_severity(entry.notice.severity))
            });
            if !active {
                if playing {
                    if let Some(current) = self.current.as_mut() {
                        current.stop_requested = true;
                    }
                    return AudioAction::Stop;
                }
                self.current = None;
            } else if !playing {
                // The clip finished. Re-evaluate due notifications on this tick.
                self.current = None;
            }
        }

        let best = center
            .entries()
            .iter()
            .enumerate()
            .filter(|(_, entry)| is_active_unread(entry, now_ms))
            .filter_map(|(index, entry)| {
                let profile = profiles.for_severity(entry.notice.severity);
                if !profile_enabled(profile) || !self.is_due(entry, profile, now_ms) {
                    return None;
                }
                Some((index, entry, profile))
            })
            .max_by_key(|(index, entry, _)| (entry.notice.severity, *index));

        if let Some(current) = &self.current {
            if !playing {
                self.current = None;
            } else if let Some((candidate_index, candidate, _)) = best {
                let current_index = center.entries().iter().position(|entry| {
                    same_notice(entry, current.origin, &current.id, &current.notice)
                });
                let current_priority = current_index.map(|index| (current.notice.severity, index));
                if current_priority
                    .is_some_and(|priority| (candidate.notice.severity, candidate_index) > priority)
                {
                    if let Some(current) = self.current.as_mut() {
                        current.stop_requested = true;
                    }
                    return AudioAction::Stop;
                }
                return AudioAction::None;
            } else {
                return AudioAction::None;
            }
        }

        if playing {
            return AudioAction::None;
        }

        let Some((_, entry, profile)) = best else {
            return AudioAction::None;
        };

        self.record_start(entry, now_ms);
        self.current = Some(CurrentPlayback {
            origin: entry.origin,
            id: entry.notice.id.clone(),
            notice: entry.notice.clone(),
            stop_requested: false,
        });
        AudioAction::Play {
            sound: profile.sound.clone(),
            volume: profile.volume,
        }
    }

    fn reconcile_history(&mut self, center: &NotificationCenter, now_ms: u64) {
        self.history.retain(|history| {
            center.entries().iter().any(|entry| {
                entry.origin == history.origin
                    && entry.notice.id == history.id
                    && is_active_unread(entry, now_ms)
            })
        });

        for entry in center
            .entries()
            .iter()
            .filter(|entry| is_active_unread(entry, now_ms))
        {
            if let Some(history) = self
                .history
                .iter_mut()
                .find(|history| history.origin == entry.origin && history.id == entry.notice.id)
            {
                if history.notice != entry.notice {
                    history.notice.clone_from(&entry.notice);
                    history.last_started_ms = None;
                }
            } else {
                self.history.push(History {
                    origin: entry.origin,
                    id: entry.notice.id.clone(),
                    notice: entry.notice.clone(),
                    last_started_ms: None,
                });
            }
        }
    }

    fn is_due(&self, entry: &Entry, profile: &AudioProfile, now_ms: u64) -> bool {
        let last_started_ms = self
            .history
            .iter()
            .find(|history| {
                history.origin == entry.origin
                    && history.id == entry.notice.id
                    && history.notice == entry.notice
            })
            .and_then(|history| history.last_started_ms);
        match profile.mode {
            AudioMode::Mute => false,
            AudioMode::Once => last_started_ms.is_none(),
            AudioMode::IntervalUntilRead => last_started_ms.is_none_or(|started| {
                now_ms.saturating_sub(started) >= u64::from(profile.interval_s) * 1_000
            }),
        }
    }

    fn record_start(&mut self, entry: &Entry, now_ms: u64) {
        if let Some(history) = self.history.iter_mut().find(|history| {
            history.origin == entry.origin
                && history.id == entry.notice.id
                && history.notice == entry.notice
        }) {
            history.last_started_ms = Some(now_ms);
        }
    }
}

fn profile_enabled(profile: &AudioProfile) -> bool {
    profile.is_valid() && profile.mode != AudioMode::Mute && profile.volume > 0
}

fn is_active_unread(entry: &Entry, now_ms: u64) -> bool {
    !entry.acknowledged && entry.deadline_ms.is_none_or(|deadline| now_ms < deadline)
}

fn same_notice(entry: &Entry, origin: Origin, id: &str, notice: &super::Notice) -> bool {
    entry.origin == origin && entry.notice.id == id && entry.notice == *notice
}

#[cfg(test)]
mod tests {
    use super::{AudioAction, AudioMode, AudioProfile, AudioProfiles, AudioScheduler};
    use crate::notifications::{Notice, NotificationCenter, Origin, Severity};

    fn notice(id: &str, severity: Severity, message: &str, timeout_s: u32) -> Notice {
        Notice {
            id: id.into(),
            title: format!("Notice {id}"),
            message: message.into(),
            severity,
            timeout_s,
        }
    }

    fn profile(mode: AudioMode, sound: &str, interval_s: u32) -> AudioProfile {
        AudioProfile {
            mode,
            sound: sound.into(),
            volume: 50,
            interval_s,
        }
    }

    fn enabled_profiles() -> AudioProfiles {
        AudioProfiles {
            info: profile(AudioMode::Once, "chime", 30),
            success: profile(AudioMode::Once, "success", 30),
            warning: profile(AudioMode::Once, "warning", 30),
            error: profile(AudioMode::Once, "error", 30),
            alarm: profile(AudioMode::Once, "alarm", 30),
        }
    }

    #[test]
    fn profiles_default_muted_with_severity_sounds_and_validate_custom_ids() {
        let defaults = AudioProfiles::default();
        assert_eq!(defaults.info, profile(AudioMode::Mute, "chime", 30));
        assert_eq!(defaults.success.sound, "success");
        assert_eq!(defaults.warning.sound, "warning");
        assert_eq!(defaults.error.sound, "error");
        assert_eq!(defaults.alarm.sound, "alarm");
        assert!(defaults.is_valid());

        let mut custom = defaults;
        custom.info.sound = "custom:future_1".into();
        assert!(custom.is_valid());
        custom.info.sound = format!("custom:{}", "a".repeat(49));
        assert!(!custom.is_valid());
        custom.info.sound = "custom:../outside".into();
        assert!(!custom.is_valid());
        custom.info.sound = "custom:".into();
        assert!(!custom.is_valid());
        custom.info.sound = "chime".into();
        custom.info.volume = 101;
        assert!(!custom.is_valid());
        custom.info.volume = 50;
        custom.info.interval_s = 0;
        assert!(!custom.is_valid());
        custom.info.interval_s = 86_401;
        assert!(!custom.is_valid());
    }

    #[test]
    fn once_plays_once_while_interval_waits_between_playback_starts() {
        let mut center = NotificationCenter::new();
        center
            .publish(
                Origin::HomeAssistant,
                notice("one", Severity::Info, "Once", 0),
                0,
            )
            .unwrap();
        let mut profiles = enabled_profiles();
        let mut scheduler = AudioScheduler::default();
        assert_eq!(
            scheduler.tick(&center, &profiles, 0, false),
            AudioAction::Play {
                sound: "chime".into(),
                volume: 50
            }
        );
        assert_eq!(
            scheduler.tick(&center, &profiles, 1, true),
            AudioAction::None
        );
        assert_eq!(
            scheduler.tick(&center, &profiles, 2, false),
            AudioAction::None
        );

        profiles.info = profile(AudioMode::IntervalUntilRead, "chime", 10);
        assert_eq!(
            scheduler.tick(&center, &profiles, 9_999, false),
            AudioAction::None
        );
        assert_eq!(
            scheduler.tick(&center, &profiles, 10_000, false),
            AudioAction::Play {
                sound: "chime".into(),
                volume: 50
            },
            "switching policy keeps history and measures the next interval from the prior start"
        );
        assert_eq!(
            scheduler.tick(&center, &profiles, 10_001, true),
            AudioAction::None
        );
        assert_eq!(
            scheduler.tick(&center, &profiles, 20_000, true),
            AudioAction::None
        );
        assert_eq!(
            scheduler.tick(&center, &profiles, 20_001, false),
            AudioAction::Play {
                sound: "chime".into(),
                volume: 50
            }
        );
    }

    #[test]
    fn highest_severity_then_newest_due_notice_wins_and_preempts() {
        let mut center = NotificationCenter::new();
        center
            .publish(
                Origin::HomeAssistant,
                notice("warning", Severity::Warning, "Warning", 0),
                0,
            )
            .unwrap();
        let mut scheduler = AudioScheduler::default();
        let profiles = enabled_profiles();
        assert_eq!(
            scheduler.tick(&center, &profiles, 0, false),
            AudioAction::Play {
                sound: "warning".into(),
                volume: 50
            }
        );
        center
            .publish(
                Origin::HomeAssistant,
                notice("error", Severity::Error, "Error", 0),
                1,
            )
            .unwrap();
        assert_eq!(
            scheduler.tick(&center, &profiles, 1, true),
            AudioAction::Stop
        );
        assert_eq!(
            scheduler.tick(&center, &profiles, 2, true),
            AudioAction::Stop
        );
        assert_eq!(
            scheduler.tick(&center, &profiles, 3, false),
            AudioAction::Play {
                sound: "error".into(),
                volume: 50
            }
        );
    }

    #[test]
    fn same_severity_uses_newest_and_repeated_identical_notices_keep_once_history() {
        let mut center = NotificationCenter::new();
        let original = notice("first", Severity::Warning, "Same", 0);
        center
            .publish(Origin::HomeAssistant, original.clone(), 0)
            .unwrap();
        let mut scheduler = AudioScheduler::default();
        let profiles = enabled_profiles();
        assert_eq!(
            scheduler.tick(&center, &profiles, 0, false),
            AudioAction::Play {
                sound: "warning".into(),
                volume: 50
            }
        );
        assert_eq!(
            center.publish(Origin::HomeAssistant, original, 1),
            Ok(false)
        );
        assert_eq!(
            scheduler.tick(&center, &profiles, 1, true),
            AudioAction::None
        );

        center
            .publish(
                Origin::HomeAssistant,
                notice("second", Severity::Warning, "Newest", 0),
                2,
            )
            .unwrap();
        assert_eq!(
            scheduler.tick(&center, &profiles, 2, true),
            AudioAction::Stop
        );
        assert_eq!(
            scheduler.tick(&center, &profiles, 3, false),
            AudioAction::Play {
                sound: "warning".into(),
                volume: 50
            }
        );
    }

    #[test]
    fn read_replacement_and_mute_stop_current_audio() {
        let mut center = NotificationCenter::new();
        let original = notice("door", Severity::Warning, "Open", 0);
        center
            .publish(Origin::HomeAssistant, original.clone(), 0)
            .unwrap();
        let mut scheduler = AudioScheduler::default();
        let mut profiles = enabled_profiles();
        profiles.warning.volume = 0;
        assert_eq!(
            scheduler.tick(&center, &profiles, 0, false),
            AudioAction::None
        );
        profiles.warning.volume = 50;
        assert!(matches!(
            scheduler.tick(&center, &profiles, 0, false),
            AudioAction::Play { .. }
        ));
        center.acknowledge(Origin::HomeAssistant, "door");
        assert_eq!(
            scheduler.tick(&center, &profiles, 1, true),
            AudioAction::Stop
        );
        assert_eq!(
            scheduler.tick(&center, &profiles, 2, false),
            AudioAction::None
        );

        center.clear(Origin::HomeAssistant, "door");
        assert_eq!(
            scheduler.tick(&center, &profiles, 3, false),
            AudioAction::None
        );
        center.publish(Origin::HomeAssistant, original, 3).unwrap();
        assert!(matches!(
            scheduler.tick(&center, &profiles, 3, false),
            AudioAction::Play { .. }
        ));
        let changed = notice("door", Severity::Warning, "Closed", 0);
        center.publish(Origin::HomeAssistant, changed, 4).unwrap();
        assert_eq!(
            scheduler.tick(&center, &profiles, 4, true),
            AudioAction::Stop
        );
        assert!(matches!(
            scheduler.tick(&center, &profiles, 5, false),
            AudioAction::Play { .. }
        ));

        profiles.warning.mode = AudioMode::Mute;
        assert_eq!(
            scheduler.tick(&center, &profiles, 6, true),
            AudioAction::Stop
        );
        assert_eq!(
            scheduler.tick(&center, &profiles, 7, false),
            AudioAction::None
        );
        profiles.warning.mode = AudioMode::Once;
        assert_eq!(
            scheduler.tick(&center, &profiles, 8, false),
            AudioAction::None
        );
    }

    #[test]
    fn expiry_and_clear_stop_current_audio() {
        let mut profiles = enabled_profiles();
        profiles.warning.mode = AudioMode::IntervalUntilRead;
        profiles.warning.interval_s = 1;
        let mut expiring = NotificationCenter::new();
        expiring
            .publish(
                Origin::HomeAssistant,
                notice("short", Severity::Warning, "Expires", 1),
                0,
            )
            .unwrap();
        let mut expiry_scheduler = AudioScheduler::default();
        assert!(matches!(
            expiry_scheduler.tick(&expiring, &profiles, 0, false),
            AudioAction::Play { .. }
        ));
        assert_eq!(
            expiry_scheduler.tick(&expiring, &profiles, 1_000, true),
            AudioAction::Stop
        );

        let mut cleared = NotificationCenter::new();
        cleared
            .publish(
                Origin::HomeAssistant,
                notice("clear", Severity::Warning, "Remove", 0),
                0,
            )
            .unwrap();
        let mut clear_scheduler = AudioScheduler::default();
        assert!(matches!(
            clear_scheduler.tick(&cleared, &profiles, 0, false),
            AudioAction::Play { .. }
        ));
        cleared.clear(Origin::HomeAssistant, "clear");
        assert_eq!(
            clear_scheduler.tick(&cleared, &profiles, 1, true),
            AudioAction::Stop
        );
        assert_eq!(
            clear_scheduler.tick(&cleared, &profiles, 2, false),
            AudioAction::None
        );
    }
}
