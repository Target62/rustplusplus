//! Audio track handler names: the one vocabulary shared by the writer (the recorder's MP4 muxer
//! names every audio track in its `moov/trak/mdia/hdlr` box) and every reader that only has the
//! file (the upload strip, the server's file check, SEC-305). ADR-0013 amendments 1–3.
//!
//! | Track | `hdlr` name |
//! |---|---|
//! | Mix | `Mix (Game)`, `Mix (Game + Voice)`, `Mix (Game + Voice + Microphone)`, `Mix (none)`, … |
//! | separate | `Game`, `Voice`, `Microphone` |
//! | Game on system loopback (SEC-301) | `Game (system loopback)`: carries `[game, voice]` |
//! | a separate track carrying more than its role | `<Role> (<sources>)`, e.g. `Voice (Game + Voice)` |
//! | legacy Mix (before SEC-201) | `Mix`: content **unknown** (may carry voice) |
//!
//! Source lists are joined with `" + "` in canonical order (Game, Voice, Microphone), without
//! duplicates; a separate track's list always includes its own role. The full set of names the
//! writer can produce is [`audio_handler_vocabulary`] (20 names) plus the legacy bare `Mix`.
//!
//! # Matching rules (normative)
//!
//! * Exact bytes only: case-sensitive, no trimming, no Unicode normalisation. `mix`, `Mix `,
//!   ` Game`, `Mix (Game)\n` and `Mix (Voice + Game)` (non-canonical order) are **not**
//!   recognised. The writer emits exactly one spelling per meaning, so anything else did not
//!   come from it.
//! * The `hdlr` name field is NUL-terminated on disk. Readers pass the bytes **up to the first
//!   NUL** (lossy UTF-8 is fine: a replacement character never matches); a name that still
//!   contains a NUL is unrecognised.
//! * Names longer than [`MAX_AUDIO_HANDLER_NAME_LEN`] are unrecognised without being parsed, so
//!   hostile input costs O(1).
//! * Fail closed: [`classify_audio_handler_name`] returns [`AudioNameClass::Unrecognised`] for
//!   anything outside the vocabulary, and callers must treat it as **may carry private audio**.
//!   Legacy bare `Mix`, `Voice`, `Microphone`, `Game (system loopback)` and any list naming
//!   Voice or Microphone are [`AudioNameClass::Private`].

use crate::clip::AudioRole;

/// Handler name of a Mix track written before SEC-201: its content is unknown and it may carry
/// voice and microphone audio. The writer no longer produces it.
pub const LEGACY_MIX_HANDLER_NAME: &str = "Mix";

/// Handler name of a Game track captured with the opt-in system-loopback fallback (SEC-301,
/// ADR-0013 amendment 2): the whole output device, so it may carry voice chat. Read back as
/// sources `[game, voice]`.
pub const GAME_SYSTEM_LOOPBACK_HANDLER_NAME: &str = "Game (system loopback)";

/// Longest name any reader needs to look at. The longest vocabulary name,
/// `Microphone (Game + Voice + Microphone)`, is 38 bytes; longer input is unrecognised.
pub const MAX_AUDIO_HANDLER_NAME_LEN: usize = 64;

const GAME: u8 = 1;
const VOICE: u8 = 2;
const MICROPHONE: u8 = 4;
/// What a system-loopback stream carries besides its own role (mirrors
/// `csl_audio::route::SYSTEM_LOOPBACK_SOURCES`).
const SYSTEM_LOOPBACK: u8 = GAME | VOICE;

const ALL_ROLES: [AudioRole; 4] = [
    AudioRole::Mix,
    AudioRole::Game,
    AudioRole::Voice,
    AudioRole::Microphone,
];

/// Source bit of a capture role; `Mix` is never a source (0).
const fn bit(role: AudioRole) -> u8 {
    match role {
        AudioRole::Mix => 0,
        AudioRole::Game => GAME,
        AudioRole::Voice => VOICE,
        AudioRole::Microphone => MICROPHONE,
    }
}

fn bits_of(sources: &[AudioRole]) -> u8 {
    sources.iter().fold(0, |acc, r| acc | bit(*r))
}

/// Canonical source list (Game, Voice, Microphone order) of a bit set.
fn roles_of(bits: u8) -> Vec<AudioRole> {
    AudioRole::SOURCES
        .into_iter()
        .filter(|r| bits & bit(*r) != 0)
        .collect()
}

/// The label of a role in handler names.
const fn label(role: AudioRole) -> &'static str {
    match role {
        AudioRole::Mix => "Mix",
        AudioRole::Game => "Game",
        AudioRole::Voice => "Voice",
        AudioRole::Microphone => "Microphone",
    }
}

fn list(bits: u8) -> String {
    let names: Vec<&str> = roles_of(bits).into_iter().map(label).collect();
    names.join(" + ")
}

fn name_for_bits(role: AudioRole, bits: u8) -> String {
    if role == AudioRole::Mix {
        return if bits == 0 {
            "Mix (none)".to_owned()
        } else {
            format!("Mix ({})", list(bits))
        };
    }
    let own = bit(role);
    let set = bits | own;
    if set == own {
        label(role).to_owned()
    } else if role == AudioRole::Game && set == SYSTEM_LOOPBACK {
        GAME_SYSTEM_LOOPBACK_HANDLER_NAME.to_owned()
    } else {
        format!("{} ({})", label(role), list(set))
    }
}

/// The `hdlr` name the recorder writes for an audio track of `role` carrying `sources`.
///
/// `sources` is read as a set: order and duplicates do not matter and `Mix` entries are
/// ignored (`Mix` is never a source). A separate track always carries its own role and is
/// named by its role alone only when it carries nothing else; a Game track carrying exactly
/// Game + Voice is `Game (system loopback)` (SEC-301). A Mix carrying nothing is `Mix (none)`.
/// The legacy bare `Mix` is never produced.
///
/// Byte-for-byte identical to `csl_capture::mux::handler::audio_handler_name` as of T2.32
/// (pinned by this module's tests).
pub fn audio_track_handler_name(role: AudioRole, sources: &[AudioRole]) -> String {
    name_for_bits(role, bits_of(sources))
}

/// A recognised audio handler name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioHandlerName {
    /// The track's role.
    pub role: AudioRole,
    /// Sources the track carries, canonical order, own role included for a separate track.
    /// `None` only for the legacy bare `Mix` (content unknown). Same meaning as
    /// [`crate::clip::AudioTrackInfo::sources`].
    pub sources: Option<Vec<AudioRole>>,
}

impl AudioHandlerName {
    /// Whether the track may carry audio of `source`; same fail-closed rule as
    /// [`crate::clip::AudioTrackInfo::may_contain`] (own role always; unknown Mix: everything).
    pub fn may_contain(&self, source: AudioRole) -> bool {
        if self.role == source {
            return true;
        }
        match &self.sources {
            Some(list) => list.contains(&source),
            None => self.role == AudioRole::Mix,
        }
    }

    /// Whether the track may carry Voice or Microphone audio (ADR-0013).
    pub fn may_contain_private_audio(&self) -> bool {
        self.may_contain(AudioRole::Voice) || self.may_contain(AudioRole::Microphone)
    }
}

/// Parse a handler name: `Some` only for the exact names the writer produces
/// ([`audio_handler_vocabulary`]) and the legacy bare `Mix`. See the module's matching rules.
pub fn parse_audio_handler_name(name: &str) -> Option<AudioHandlerName> {
    if name.len() > MAX_AUDIO_HANDLER_NAME_LEN {
        return None;
    }
    if name == LEGACY_MIX_HANDLER_NAME {
        return Some(AudioHandlerName {
            role: AudioRole::Mix,
            sources: None,
        });
    }
    let (role, bits) =
        if let Some(role) = AudioRole::SOURCES.into_iter().find(|r| label(*r) == name) {
            (role, bit(role))
        } else if name == GAME_SYSTEM_LOOPBACK_HANDLER_NAME {
            (AudioRole::Game, SYSTEM_LOOPBACK)
        } else {
            let (head, inner) = name.strip_suffix(')')?.split_once(" (")?;
            let role = ALL_ROLES.into_iter().find(|r| label(*r) == head)?;
            let mut bits = 0u8;
            if inner != "none" {
                for part in inner.split(" + ") {
                    let source = AudioRole::SOURCES.into_iter().find(|r| label(*r) == part)?;
                    bits |= bit(source);
                }
            }
            (role, bits)
        };
    // Canonical spelling only: order, no duplicates, `none` only for an empty Mix, own role
    // included, the system-loopback alias where it applies.
    if name_for_bits(role, bits) != name {
        return None;
    }
    Some(AudioHandlerName {
        role,
        sources: Some(roles_of(bits | bit(role))),
    })
}

/// What an audio track's handler name says about private (Voice/Microphone) audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioNameClass {
    /// Recognised and carries no Voice or Microphone audio.
    Clean,
    /// Recognised and carries (or, legacy bare `Mix`, may carry) Voice or Microphone audio.
    Private,
    /// Not a name the recorder writes: content unknown, **treated as private** (fail closed).
    Unrecognised,
}

impl AudioNameClass {
    /// `true` for [`AudioNameClass::Private`] and [`AudioNameClass::Unrecognised`].
    pub fn may_contain_private_audio(self) -> bool {
        !matches!(self, AudioNameClass::Clean)
    }
}

/// Classify an audio track's handler name (fail closed; see the module's matching rules).
pub fn classify_audio_handler_name(name: &str) -> AudioNameClass {
    match parse_audio_handler_name(name) {
        None => AudioNameClass::Unrecognised,
        Some(n) if n.may_contain_private_audio() => AudioNameClass::Private,
        Some(_) => AudioNameClass::Clean,
    }
}

/// Every name [`audio_track_handler_name`] can produce, without duplicates: 8 Mix names and 4
/// per separate role (20). The legacy bare `Mix` is not included (it is recognised, never
/// written).
pub fn audio_handler_vocabulary() -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(20);
    for role in ALL_ROLES {
        for bits in 0..8u8 {
            let name = name_for_bits(role, bits);
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use AudioRole::{Game, Microphone, Mix, Voice};

    /// Every subset of the three sources, as a role list.
    fn subsets() -> Vec<Vec<AudioRole>> {
        (0..8u8).map(roles_of).collect()
    }

    /// The full documented vocabulary, pinned byte for byte, with its class.
    const VOCABULARY: [(&str, AudioRole, &[AudioRole], AudioNameClass); 20] = {
        use AudioNameClass::{Clean, Private};
        [
            ("Mix (none)", Mix, &[], Clean),
            ("Mix (Game)", Mix, &[Game], Clean),
            ("Mix (Voice)", Mix, &[Voice], Private),
            ("Mix (Game + Voice)", Mix, &[Game, Voice], Private),
            ("Mix (Microphone)", Mix, &[Microphone], Private),
            ("Mix (Game + Microphone)", Mix, &[Game, Microphone], Private),
            (
                "Mix (Voice + Microphone)",
                Mix,
                &[Voice, Microphone],
                Private,
            ),
            (
                "Mix (Game + Voice + Microphone)",
                Mix,
                &[Game, Voice, Microphone],
                Private,
            ),
            ("Game", Game, &[Game], Clean),
            ("Game (system loopback)", Game, &[Game, Voice], Private),
            (
                "Game (Game + Microphone)",
                Game,
                &[Game, Microphone],
                Private,
            ),
            (
                "Game (Game + Voice + Microphone)",
                Game,
                &[Game, Voice, Microphone],
                Private,
            ),
            ("Voice", Voice, &[Voice], Private),
            ("Voice (Game + Voice)", Voice, &[Game, Voice], Private),
            (
                "Voice (Voice + Microphone)",
                Voice,
                &[Voice, Microphone],
                Private,
            ),
            (
                "Voice (Game + Voice + Microphone)",
                Voice,
                &[Game, Voice, Microphone],
                Private,
            ),
            ("Microphone", Microphone, &[Microphone], Private),
            (
                "Microphone (Game + Microphone)",
                Microphone,
                &[Game, Microphone],
                Private,
            ),
            (
                "Microphone (Voice + Microphone)",
                Microphone,
                &[Voice, Microphone],
                Private,
            ),
            (
                "Microphone (Game + Voice + Microphone)",
                Microphone,
                &[Game, Voice, Microphone],
                Private,
            ),
        ]
    };

    #[test]
    fn vocabulary_is_pinned() {
        let names: Vec<&str> = VOCABULARY.iter().map(|v| v.0).collect();
        assert_eq!(audio_handler_vocabulary(), names);
        for (name, role, sources, class) in VOCABULARY {
            assert_eq!(audio_track_handler_name(role, sources), name);
            assert_eq!(
                parse_audio_handler_name(name),
                Some(AudioHandlerName {
                    role,
                    sources: Some(sources.to_vec())
                }),
                "{name}"
            );
            assert_eq!(classify_audio_handler_name(name), class, "{name}");
            assert!(name.len() <= MAX_AUDIO_HANDLER_NAME_LEN);
        }
        assert_eq!(
            VOCABULARY.iter().map(|v| v.0.len()).max(),
            Some("Microphone (Game + Voice + Microphone)".len())
        );
    }

    #[test]
    fn every_role_and_source_set_round_trips() {
        for role in ALL_ROLES {
            for sources in subsets() {
                let name = audio_track_handler_name(role, &sources);
                let parsed = parse_audio_handler_name(&name).expect(&name);
                assert_eq!(parsed.role, role, "{name}");
                let mut want = sources.clone();
                if role != Mix && !want.contains(&role) {
                    want.push(role);
                }
                assert_eq!(
                    parsed.sources,
                    Some(crate::clip::canonical_sources(&want)),
                    "{name}"
                );
                // The class agrees with the contract's track rule for the same role/sources.
                let track = crate::clip::AudioTrackInfo {
                    index: 0,
                    role,
                    codec: crate::clip::AudioCodec::Aac,
                    sample_rate: 48_000,
                    channels: 2,
                    bitrate_kbps: 160,
                    sources: Some(sources.clone()),
                };
                assert_eq!(
                    classify_audio_handler_name(&name).may_contain_private_audio(),
                    track.may_contain_private_audio(),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn writer_reads_sources_as_a_set() {
        assert_eq!(
            audio_track_handler_name(Mix, &[Voice, Game, Game, Mix]),
            "Mix (Game + Voice)"
        );
        assert_eq!(audio_track_handler_name(Mix, &[Mix]), "Mix (none)");
        assert_eq!(audio_track_handler_name(Voice, &[]), "Voice");
        // Own role always included; the system-loopback alias applies to Game + Voice only.
        assert_eq!(
            audio_track_handler_name(Game, &[Voice]),
            "Game (system loopback)"
        );
        assert_eq!(
            audio_track_handler_name(Game, &[Voice, Microphone]),
            "Game (Game + Voice + Microphone)"
        );
        assert_eq!(
            audio_track_handler_name(Voice, &[Game]),
            "Voice (Game + Voice)"
        );
    }

    #[test]
    fn legacy_mix_is_private_with_unknown_sources() {
        let p = parse_audio_handler_name(LEGACY_MIX_HANDLER_NAME).unwrap();
        assert_eq!(p.role, Mix);
        assert_eq!(p.sources, None);
        assert!(p.may_contain(Voice) && p.may_contain(Microphone) && p.may_contain(Game));
        assert_eq!(classify_audio_handler_name("Mix"), AudioNameClass::Private);
    }

    #[test]
    fn anything_else_is_unrecognised_and_fails_closed() {
        let long = format!("Mix ({})", ["Game"; 20].join(" + "));
        for bad in [
            // Empty, foreign muxers, near misses.
            "",
            "SoundHandler",
            "Sound Media Handler",
            "Voice chat",
            "Speaker (Game)",
            "Bogus (Game)",
            "Mix (Game",
            "Mix Game)",
            "Mix ()",
            "Mix (Mix)",
            "Mix (Game + Bogus)",
            "Mix (Game, Voice)",
            "Mix (Game+Voice)",
            "Mix (none + Game)",
            "Mix (system loopback)",
            "Voice (system loopback)",
            "Game (system  loopback)",
            // Casing and whitespace: exact bytes only.
            "mix",
            "MIX (GAME)",
            "mix (game)",
            "game",
            "Game (System Loopback)",
            "game (system loopback)",
            " Game",
            "Game ",
            "Mix (Game) ",
            " Mix (Game)",
            "Mix  (Game)",
            "Mix (Game)\n",
            "Mix (Game)\0",
            "Game\0",
            "Mix\u{a0}(Game)",
            "Mix (Game\u{fffd})",
            // Non-canonical spellings of real meanings.
            "Mix (Voice + Game)",
            "Mix (Game + Game)",
            "Game (Game)",
            "Game (none)",
            "Game ()",
            "Game (Voice)",
            "Game (Game + Voice)",
            "Voice (Game)",
            "Voice (Voice)",
            "Voice (Voice + Game)",
            "Microphone (Microphone)",
            "Voice (none)",
            &long,
        ] {
            assert_eq!(parse_audio_handler_name(bad), None, "{bad:?}");
            assert_eq!(
                classify_audio_handler_name(bad),
                AudioNameClass::Unrecognised,
                "{bad:?}"
            );
            assert!(classify_audio_handler_name(bad).may_contain_private_audio());
        }
        let huge = "M".repeat(10_000);
        assert_eq!(
            classify_audio_handler_name(&huge),
            AudioNameClass::Unrecognised
        );
    }
}
