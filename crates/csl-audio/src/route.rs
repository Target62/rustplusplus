//! How a capture source reaches its audio, and what that means for the labels its frames carry
//! (SEC-301, ADR-0013).
//!
//! Game audio is captured with WASAPI **process loopback** of the game's process tree. When the
//! OS cannot do that (Windows < 10 build 19041, or the activation API is not implemented or not
//! registered), the only alternative is **system loopback** of the default output device, which
//! carries every app's sound, Discord included. That fallback is opt-in
//! (`AudioSettings::allow_system_loopback_fallback`, default off). When it is in use, the frames
//! are stamped `{Game, Voice}` so every downstream privacy gate treats them as voice.
//!
//! Everything here is platform-independent so the policy is unit-tested on every host; the
//! Windows capture thread (`win::capture`) only feeds it HRESULTs and the OS build check.

use crate::sources::SourceSet;
use csl_contracts::clip::AudioRole;
use csl_contracts::recorder::GameAudioMode;
use csl_contracts::settings::AudioSettings;
use std::time::Duration;

/// How a capture source is capturing. Reported by sources with
/// [`crate::SourceEvent::Route`] **before** the first packet captured on that route; a source
/// that never reports one is [`SourceRoute::Direct`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SourceRoute {
    /// Captures only its own role: process loopback of the target's process tree, or an input
    /// endpoint. Also the route while waiting for the target process or retrying a transient
    /// activation error.
    #[default]
    Direct,
    /// Loopback of the whole default render endpoint: every app's sound, voice chat included.
    SystemLoopback,
    /// Nothing can be captured: process loopback is unsupported on this PC and the
    /// system-loopback fallback is not allowed. The source delivers no packets.
    Unavailable,
}

/// What a system-loopback stream may carry besides the source's own role: game audio and voice
/// chat (Discord, browser and media audio all play on the default output device).
pub const SYSTEM_LOOPBACK_SOURCES: SourceSet =
    SourceSet::only(AudioRole::Game).union(SourceSet::only(AudioRole::Voice));

impl SourceRoute {
    /// The sources a stream of a `role` source on this route may carry.
    pub const fn sources(self, role: AudioRole) -> SourceSet {
        match self {
            SourceRoute::Direct | SourceRoute::Unavailable => SourceSet::only(role),
            SourceRoute::SystemLoopback => SourceSet::only(role).union(SYSTEM_LOOPBACK_SOURCES),
        }
    }

    /// The contract view for the Game source.
    pub const fn game_audio_mode(self) -> GameAudioMode {
        match self {
            SourceRoute::Direct => GameAudioMode::ProcessLoopback,
            SourceRoute::SystemLoopback => GameAudioMode::SystemLoopback,
            SourceRoute::Unavailable => GameAudioMode::Unavailable,
        }
    }
}

/// `E_NOTIMPL`: the activation API exists but does not implement process loopback.
pub const HRESULT_E_NOTIMPL: i32 = 0x8000_4001_u32 as i32;
/// `REGDB_E_CLASSNOTREG`: the process-loopback virtual device class is not registered.
pub const HRESULT_REGDB_E_CLASSNOTREG: i32 = 0x8004_0154_u32 as i32;

/// Why a process-loopback activation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivationFailure {
    /// The OS cannot do process loopback: stays so until the recorder restarts.
    Unsupported,
    /// Anything else (audio service busy or restarting, access denied, out of memory, a timeout,
    /// the target exiting mid-activation …): transient, retried with back-off.
    Failed,
}

/// Classify an `ActivateAudioInterfaceAsync` / activation-result HRESULT (SEC-301). Only
/// "not implemented" and "class not registered" mean the feature is missing; every other error
/// is transient. (The OS build check is applied before activation is attempted.)
pub const fn classify_activation_error(hresult: i32) -> ActivationFailure {
    match hresult {
        HRESULT_E_NOTIMPL | HRESULT_REGDB_E_CLASSNOTREG => ActivationFailure::Unsupported,
        _ => ActivationFailure::Failed,
    }
}

/// Whether a process-loopback source of `role` may fall back to system loopback: only the Game
/// source, and only when the user opted in (`allow_system_loopback_fallback`, default off).
/// Voice never falls back (it would capture everything, not the voice app).
pub fn system_fallback_allowed(role: AudioRole, settings: &AudioSettings) -> bool {
    role == AudioRole::Game && settings.allow_system_loopback_fallback
}

/// Route decisions of a process-loopback source (Game, Voice).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopbackPolicy {
    supported: bool,
    allow_system_fallback: bool,
}

impl LoopbackPolicy {
    /// `os_supported`: the OS build check passed. `allow_system_fallback`: the source may fall
    /// back to system loopback (Game only, and only with
    /// `AudioSettings::allow_system_loopback_fallback`).
    pub const fn new(os_supported: bool, allow_system_fallback: bool) -> Self {
        Self {
            supported: os_supported,
            allow_system_fallback,
        }
    }

    /// The route to use now.
    pub const fn route(&self) -> SourceRoute {
        if self.supported {
            SourceRoute::Direct
        } else if self.allow_system_fallback {
            SourceRoute::SystemLoopback
        } else {
            SourceRoute::Unavailable
        }
    }

    /// Record a failed activation. Returns `true` when the route changed (retry at once on
    /// the new route); `false` for a transient failure (retry the same route after back-off).
    pub fn on_activation_failure(&mut self, failure: ActivationFailure) -> bool {
        match failure {
            ActivationFailure::Unsupported => std::mem::replace(&mut self.supported, false),
            ActivationFailure::Failed => false,
        }
    }
}

/// Bounded exponential back-off between reopen attempts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    min: Duration,
    max: Duration,
    next: Duration,
}

impl Backoff {
    pub const fn new(min: Duration, max: Duration) -> Self {
        Self {
            min,
            max,
            next: min,
        }
    }

    /// The delay to wait now; doubles the following one, up to `max`.
    pub fn next_delay(&mut self) -> Duration {
        let d = self.next;
        self.next = (self.next * 2).min(self.max);
        d
    }

    /// After a success: the next failure waits `min` again.
    pub fn reset(&mut self) {
        self.next = self.min;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_not_implemented_and_class_not_registered_are_unsupported() {
        use ActivationFailure::*;
        assert_eq!(classify_activation_error(HRESULT_E_NOTIMPL), Unsupported);
        assert_eq!(
            classify_activation_error(HRESULT_REGDB_E_CLASSNOTREG),
            Unsupported
        );
        for transient in [
            0x8007_0005_u32, // E_ACCESSDENIED
            0x8007_000E,     // E_OUTOFMEMORY
            0x8007_0057,     // E_INVALIDARG
            0x8000_4005,     // E_FAIL
            0x8889_0010,     // AUDCLNT_E_DEVICE_IN_USE
            0x8889_0004,     // AUDCLNT_E_DEVICE_INVALIDATED
            0x8889_0026,     // AUDCLNT_E_RESOURCES_INVALIDATED
            0x8007_05B4,     // ERROR_TIMEOUT
            0x8001_0108,     // RPC_E_DISCONNECTED (audio service restarting)
            0,
        ] {
            assert_eq!(
                classify_activation_error(transient as i32),
                Failed,
                "{transient:#x}"
            );
        }
    }

    #[test]
    fn fallback_is_opt_in_and_game_only() {
        let mut s = AudioSettings::default();
        assert!(!s.allow_system_loopback_fallback, "default must be off");
        for r in AudioRole::SOURCES {
            assert!(!system_fallback_allowed(r, &s), "{r:?}");
        }
        // Default settings on an unsupported OS: the Game track records nothing.
        assert_eq!(
            LoopbackPolicy::new(false, system_fallback_allowed(AudioRole::Game, &s)).route(),
            SourceRoute::Unavailable
        );
        s.allow_system_loopback_fallback = true;
        assert!(system_fallback_allowed(AudioRole::Game, &s));
        assert!(!system_fallback_allowed(AudioRole::Voice, &s));
        assert!(!system_fallback_allowed(AudioRole::Microphone, &s));
        assert_eq!(
            LoopbackPolicy::new(false, system_fallback_allowed(AudioRole::Game, &s)).route(),
            SourceRoute::SystemLoopback
        );
    }

    #[test]
    fn transient_failures_are_not_sticky_and_unsupported_falls_back_only_when_allowed() {
        // Default settings: fallback off.
        let mut p = LoopbackPolicy::new(true, false);
        assert_eq!(p.route(), SourceRoute::Direct);
        for _ in 0..100 {
            assert!(!p.on_activation_failure(ActivationFailure::Failed));
            assert_eq!(
                p.route(),
                SourceRoute::Direct,
                "a transient error is sticky"
            );
        }
        assert!(p.on_activation_failure(ActivationFailure::Unsupported));
        assert_eq!(p.route(), SourceRoute::Unavailable);
        assert!(!p.on_activation_failure(ActivationFailure::Unsupported));
        // Opted in.
        let mut p = LoopbackPolicy::new(true, true);
        assert!(!p.on_activation_failure(ActivationFailure::Failed));
        assert_eq!(p.route(), SourceRoute::Direct);
        assert!(p.on_activation_failure(ActivationFailure::Unsupported));
        assert_eq!(p.route(), SourceRoute::SystemLoopback);
        // The OS build check.
        assert_eq!(
            LoopbackPolicy::new(false, false).route(),
            SourceRoute::Unavailable
        );
        assert_eq!(
            LoopbackPolicy::new(false, true).route(),
            SourceRoute::SystemLoopback
        );
    }

    #[test]
    fn system_loopback_is_labelled_as_voice() {
        let game = SourceRoute::SystemLoopback.sources(AudioRole::Game);
        assert_eq!(game.to_vec(), [AudioRole::Game, AudioRole::Voice]);
        assert!(game.contains_private());
        for r in AudioRole::SOURCES {
            assert_eq!(SourceRoute::Direct.sources(r), SourceSet::only(r));
            assert_eq!(SourceRoute::Unavailable.sources(r), SourceSet::only(r));
            assert!(SourceRoute::SystemLoopback.sources(r).contains(r));
            assert!(SourceRoute::SystemLoopback.sources(r).contains_private());
        }
        assert_eq!(
            SourceRoute::default().game_audio_mode(),
            GameAudioMode::ProcessLoopback
        );
        assert_eq!(
            SourceRoute::SystemLoopback.game_audio_mode(),
            GameAudioMode::SystemLoopback
        );
        assert_eq!(
            SourceRoute::Unavailable.game_audio_mode(),
            GameAudioMode::Unavailable
        );
    }

    #[test]
    fn backoff_is_bounded_and_resets() {
        let mut b = Backoff::new(Duration::from_millis(250), Duration::from_secs(5));
        let delays: Vec<u128> = (0..8).map(|_| b.next_delay().as_millis()).collect();
        assert_eq!(delays, [250, 500, 1000, 2000, 4000, 5000, 5000, 5000]);
        b.reset();
        assert_eq!(b.next_delay(), Duration::from_millis(250));
    }
}
