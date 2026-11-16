//! Deterministic audio focus for the tablet's single speaker path.
//!
//! Codec and transport code submit sessions here instead of opening the speaker directly.
//! Only general media is resumable. Conversational and alert audio is time-sensitive and is
//! discarded when a higher-priority source preempts it.

use std::collections::VecDeque;

/// Hard upper bound for source identifiers received from another subsystem.
pub const MAX_AUDIO_SESSION_ID_BYTES: usize = 128;
/// Recent session identifiers retained for replay rejection.
pub const REMEMBERED_AUDIO_SESSIONS: usize = 32;

/// Speaker sources, in ascending focus priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioSource {
    Media,
    Assist,
    Doorbell,
    Intercom,
    Emergency,
}

impl AudioSource {
    #[must_use]
    pub const fn priority(self) -> u8 {
        match self {
            Self::Media => 0,
            Self::Assist => 1,
            Self::Doorbell => 2,
            Self::Intercom => 3,
            Self::Emergency => 4,
        }
    }

    #[must_use]
    pub const fn loops(self) -> bool {
        matches!(self, Self::Emergency)
    }

    #[must_use]
    pub const fn can_resume(self) -> bool {
        matches!(self, Self::Media)
    }
}

/// One logical producer of speaker samples.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioSession {
    pub id: String,
    pub source: AudioSource,
}

impl AudioSession {
    /// Returns `None` for an identifier that cannot safely cross the management boundary.
    #[must_use]
    pub fn new(id: impl Into<String>, source: AudioSource) -> Option<Self> {
        let id = id.into();
        (!id.is_empty()
            && id.len() <= MAX_AUDIO_SESSION_ID_BYTES
            && !id.chars().any(char::is_control))
        .then_some(Self { id, source })
    }
}

/// Result of asking for focus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusChange {
    Started,
    Preempted { stopped: AudioSession },
    Rejected { active: AudioSession },
    Duplicate,
}

/// Result of ending the active session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusRelease {
    Resumed { session: AudioSession },
    Idle,
    NotActive,
}

/// Focus owner and one suspended media session.
///
/// A single media session is enough because a second media request replaces no active source;
/// playlist/queue semantics belong to the media player, not the focus arbiter.
#[derive(Debug, Default)]
pub struct AudioFocus {
    active: Option<AudioSession>,
    suspended_media: Option<AudioSession>,
    known_ids: VecDeque<String>,
}

impl AudioFocus {
    #[must_use]
    pub const fn active(&self) -> Option<&AudioSession> {
        self.active.as_ref()
    }

    #[must_use]
    pub const fn suspended_media(&self) -> Option<&AudioSession> {
        self.suspended_media.as_ref()
    }

    /// Requests immediate speaker ownership.
    ///
    /// Equal-priority requests do not interrupt each other. A source must explicitly finish or
    /// stop before a peer starts, which prevents two announcements or doorbells racing.
    pub fn request(&mut self, requested: AudioSession) -> FocusChange {
        if self.known_ids.contains(&requested.id) {
            return FocusChange::Duplicate;
        }
        if self.known_ids.len() == REMEMBERED_AUDIO_SESSIONS {
            self.known_ids.pop_front();
        }
        self.known_ids.push_back(requested.id.clone());
        let Some(current) = self.active.as_ref() else {
            self.active = Some(requested);
            return FocusChange::Started;
        };
        if requested.source.priority() <= current.source.priority() {
            return FocusChange::Rejected {
                active: current.clone(),
            };
        }

        let Some(stopped) = self.active.replace(requested) else {
            return FocusChange::Started;
        };
        if stopped.source.can_resume() {
            self.suspended_media = Some(stopped.clone());
        }
        FocusChange::Preempted { stopped }
    }

    /// Releases only the current owner. Stale completion events cannot stop another source.
    pub fn release(&mut self, session_id: &str) -> FocusRelease {
        if self.active.as_ref().map(|session| session.id.as_str()) != Some(session_id) {
            return FocusRelease::NotActive;
        }
        self.active = None;
        if let Some(session) = self.suspended_media.take() {
            self.active = Some(session.clone());
            return FocusRelease::Resumed { session };
        }
        FocusRelease::Idle
    }

    /// Rolls back a focus request when the hardware path could not be configured.
    ///
    /// The failed identifier remains remembered, so replaying the same authenticated command
    /// cannot unexpectedly start audio later. Only the focus ownership transition is reverted.
    pub fn rollback_start(&mut self, session_id: &str, preempted: Option<AudioSession>) -> bool {
        if self.active.as_ref().map(|session| session.id.as_str()) != Some(session_id) {
            return false;
        }
        if preempted
            .as_ref()
            .is_some_and(|session| session.source.can_resume())
        {
            self.suspended_media = None;
        }
        self.active = preempted;
        true
    }

    /// Stops a suspended media session, for example after HA sends media stop while an alarm
    /// owns focus.
    pub fn discard_suspended(&mut self, session_id: &str) -> bool {
        if self
            .suspended_media
            .as_ref()
            .is_some_and(|session| session.id == session_id)
        {
            self.suspended_media = None;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{AudioFocus, AudioSession, AudioSource, FocusChange, FocusRelease};

    fn session(id: &str, source: AudioSource) -> AudioSession {
        AudioSession::new(id, source).expect("valid fixture")
    }

    #[test]
    fn priorities_and_signal_semantics_are_fixed() {
        assert!(AudioSource::Emergency.priority() > AudioSource::Intercom.priority());
        assert!(AudioSource::Intercom.priority() > AudioSource::Doorbell.priority());
        assert!(AudioSource::Doorbell.priority() > AudioSource::Assist.priority());
        assert!(AudioSource::Assist.priority() > AudioSource::Media.priority());
        assert!(AudioSource::Emergency.loops());
        assert!(!AudioSource::Doorbell.loops());
        assert!(AudioSource::Media.can_resume());
        assert!(!AudioSource::Assist.can_resume());
    }

    #[test]
    fn only_media_is_suspended_and_resumed() {
        let mut focus = AudioFocus::default();
        assert_eq!(
            focus.request(session("media-1", AudioSource::Media)),
            FocusChange::Started
        );
        assert_eq!(
            focus.request(session("door-1", AudioSource::Doorbell)),
            FocusChange::Preempted {
                stopped: session("media-1", AudioSource::Media)
            }
        );
        assert_eq!(
            focus.release("door-1"),
            FocusRelease::Resumed {
                session: session("media-1", AudioSource::Media)
            }
        );

        assert!(matches!(
            focus.request(session("assist-1", AudioSource::Assist)),
            FocusChange::Preempted { .. }
        ));
        assert!(matches!(
            focus.request(session("intercom-1", AudioSource::Intercom)),
            FocusChange::Preempted { .. }
        ));
        assert_eq!(
            focus.release("intercom-1"),
            FocusRelease::Resumed {
                session: session("media-1", AudioSource::Media)
            }
        );
    }

    #[test]
    fn lower_and_equal_priority_never_interrupt() {
        let mut focus = AudioFocus::default();
        focus.request(session("call-1", AudioSource::Intercom));
        for (id, source) in [
            ("call-2", AudioSource::Intercom),
            ("door", AudioSource::Doorbell),
            ("assist", AudioSource::Assist),
            ("media", AudioSource::Media),
        ] {
            assert_eq!(
                focus.request(session(id, source)),
                FocusChange::Rejected {
                    active: session("call-1", AudioSource::Intercom)
                }
            );
        }
    }

    #[test]
    fn emergency_preempts_every_source_and_stale_completion_is_harmless() {
        let mut focus = AudioFocus::default();
        focus.request(session("door", AudioSource::Doorbell));
        assert!(matches!(
            focus.request(session("fire", AudioSource::Emergency)),
            FocusChange::Preempted { .. }
        ));
        assert_eq!(focus.release("door"), FocusRelease::NotActive);
        assert_eq!(
            focus.active().map(|session| session.id.as_str()),
            Some("fire")
        );
        assert_eq!(focus.release("fire"), FocusRelease::Idle);
    }

    #[test]
    fn failed_hardware_start_restores_the_preempted_owner() {
        let mut focus = AudioFocus::default();
        focus.request(session("media", AudioSource::Media));
        let preempted = match focus.request(session("door", AudioSource::Doorbell)) {
            FocusChange::Preempted { stopped } => Some(stopped),
            other => panic!("unexpected focus result: {other:?}"),
        };
        assert!(focus.rollback_start("door", preempted));
        assert_eq!(focus.active(), Some(&session("media", AudioSource::Media)));
        assert!(focus.suspended_media().is_none());
        assert_eq!(
            focus.request(session("door", AudioSource::Doorbell)),
            FocusChange::Duplicate
        );
    }

    #[test]
    fn identifiers_and_replays_are_rejected() {
        assert!(AudioSession::new("", AudioSource::Media).is_none());
        assert!(AudioSession::new("bad\n", AudioSource::Media).is_none());
        assert!(AudioSession::new("x".repeat(129), AudioSource::Media).is_none());

        let mut focus = AudioFocus::default();
        let item = session("once", AudioSource::Doorbell);
        assert_eq!(focus.request(item.clone()), FocusChange::Started);
        assert_eq!(focus.release("once"), FocusRelease::Idle);
        assert_eq!(focus.request(item), FocusChange::Duplicate);
    }

    #[test]
    fn stopped_media_does_not_resume_after_alert() {
        let mut focus = AudioFocus::default();
        focus.request(session("media", AudioSource::Media));
        focus.request(session("fire", AudioSource::Emergency));
        assert!(focus.discard_suspended("media"));
        assert_eq!(focus.release("fire"), FocusRelease::Idle);
    }
}
