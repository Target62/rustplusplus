//! Audio track handler names: the role of each audio track and, for the Mix, which capture
//! sources it carries (ADR-0013 amendment, SEC-201). This makes every clip file
//! self-describing, so tools that only have the file (the upload strip,
//! [`super::probe_audio_tracks`]) can decide without trusting library metadata (SEC-212).
//!
//! | Track | `hdlr` name |
//! |---|---|
//! | Mix | `Mix (Game)`, `Mix (Game + Voice)`, `Mix (Game + Voice + Microphone)`, `Mix (none)` |
//! | separate | `Game`, `Voice`, `Microphone` |
//! | Game on system loopback (SEC-301) | `Game (system loopback)`: carries `[game, voice]` |
//! | any other separate track carrying more than its role | `<Role> (<sources>)`, e.g. `Voice (Game + Voice)` |
//!
//! A bare `Mix` was written before SEC-201: its content is **unknown** (it may carry voice).
//! Any other name is unidentified. Only the exact canonical strings are accepted.

use csl_audio::SourceSet;
use csl_audio::route::SYSTEM_LOOPBACK_SOURCES;
use csl_contracts::clip::AudioRole;

/// Handler name of a Game track captured with the opt-in system-loopback fallback: the whole
/// output device, so it may carry voice (SEC-301).
pub(crate) const GAME_SYSTEM_LOOPBACK: &str = "Game (system loopback)";

fn list(sources: SourceSet) -> String {
    let names: Vec<&str> = sources.roles().map(label).collect();
    names.join(" + ")
}

fn label(role: AudioRole) -> &'static str {
    match role {
        AudioRole::Mix => "Mix",
        AudioRole::Game => "Game",
        AudioRole::Voice => "Voice",
        AudioRole::Microphone => "Microphone",
    }
}

/// The `hdlr` name written for an audio track of `role` carrying `sources`. A separate track
/// always carries its own role; it is named by its role alone only when it carries nothing
/// else (SEC-301: a Game track on system loopback is `Game (system loopback)`).
pub(crate) fn audio_handler_name(role: AudioRole, sources: SourceSet) -> String {
    if role == AudioRole::Mix {
        return if sources.is_empty() {
            "Mix (none)".to_owned()
        } else {
            format!("Mix ({})", list(sources))
        };
    }
    let set = sources.union(SourceSet::only(role));
    if set == SourceSet::only(role) {
        label(role).to_owned()
    } else if role == AudioRole::Game && set == SYSTEM_LOOPBACK_SOURCES {
        GAME_SYSTEM_LOOPBACK.to_owned()
    } else {
        format!("{} ({})", label(role), list(set))
    }
}

/// Parse a name written by [`audio_handler_name`]: `Some((role, sources))`, where `sources` is
/// `None` for the legacy bare `Mix` (unknown content). `None` for any name this muxer does not
/// write (unidentified track).
pub(crate) fn parse_audio_handler_name(name: &str) -> Option<(AudioRole, Option<SourceSet>)> {
    let separate = |r| Some((r, Some(SourceSet::only(r))));
    match name {
        "Mix" => Some((AudioRole::Mix, None)),
        "Game" => separate(AudioRole::Game),
        "Voice" => separate(AudioRole::Voice),
        "Microphone" => separate(AudioRole::Microphone),
        GAME_SYSTEM_LOOPBACK => Some((AudioRole::Game, Some(SYSTEM_LOOPBACK_SOURCES))),
        _ => {
            let (head, inner) = name.strip_suffix(')')?.split_once(" (")?;
            let role = [
                AudioRole::Mix,
                AudioRole::Game,
                AudioRole::Voice,
                AudioRole::Microphone,
            ]
            .into_iter()
            .find(|r| label(*r) == head)?;
            let mut set = SourceSet::EMPTY;
            if inner != "none" {
                for part in inner.split(" + ") {
                    let source = AudioRole::SOURCES.into_iter().find(|r| label(*r) == part)?;
                    set.insert(source);
                }
            }
            // Canonical form only (order, no duplicates, "none" only for an empty Mix, own role
            // included, the system-loopback alias where it applies).
            (audio_handler_name(role, set) == name).then_some((role, Some(set)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_unknown_names_are_rejected() {
        for bits in 0..8u8 {
            let set = SourceSet::from_bits(bits);
            let name = audio_handler_name(AudioRole::Mix, set);
            assert_eq!(
                parse_audio_handler_name(&name),
                Some((AudioRole::Mix, Some(set))),
                "{name}"
            );
        }
        assert_eq!(
            audio_handler_name(AudioRole::Mix, SourceSet::from_bits(0b111)),
            "Mix (Game + Voice + Microphone)"
        );
        assert_eq!(
            audio_handler_name(AudioRole::Mix, SourceSet::EMPTY),
            "Mix (none)"
        );
        assert_eq!(
            audio_handler_name(AudioRole::Voice, SourceSet::EMPTY),
            "Voice"
        );
        for r in AudioRole::SOURCES {
            assert_eq!(
                parse_audio_handler_name(label(r)),
                Some((r, Some(SourceSet::only(r))))
            );
        }
        // SEC-301: separate tracks carrying more than their role say so, and round-trip.
        let game_voice = SourceSet::from_iter([AudioRole::Game, AudioRole::Voice]);
        assert_eq!(
            audio_handler_name(AudioRole::Game, game_voice),
            "Game (system loopback)"
        );
        assert_eq!(
            audio_handler_name(AudioRole::Game, SourceSet::only(AudioRole::Voice)),
            "Game (system loopback)",
            "own role always included"
        );
        assert_eq!(
            parse_audio_handler_name("Game (system loopback)"),
            Some((AudioRole::Game, Some(game_voice)))
        );
        for r in AudioRole::SOURCES {
            for bits in 0..8u8 {
                let set = SourceSet::from_bits(bits).union(SourceSet::only(r));
                let name = audio_handler_name(r, SourceSet::from_bits(bits));
                assert_eq!(
                    parse_audio_handler_name(&name),
                    Some((r, Some(set))),
                    "{name}"
                );
            }
        }
        assert_eq!(
            audio_handler_name(AudioRole::Game, SourceSet::from_bits(0b111)),
            "Game (Game + Voice + Microphone)"
        );
        assert_eq!(
            audio_handler_name(AudioRole::Voice, SourceSet::only(AudioRole::Game)),
            "Voice (Game + Voice)"
        );
        assert_eq!(
            parse_audio_handler_name("Mix"),
            Some((AudioRole::Mix, None)),
            "legacy Mix: unknown content"
        );
        for bad in [
            "",
            "SoundHandler",
            "mix",
            "Mix ()",
            "Mix (Voice + Game)",
            "Mix (Game + Game)",
            "Mix (Game, Voice)",
            "Mix (none + Game)",
            "Mix (Game) ",
            "Voice chat",
            "Game (Game + Voice)",
            "Game (Game)",
            "Game (none)",
            "Game ()",
            "Game (Voice)",
            "Game (system  loopback)",
            "Voice (system loopback)",
            "Mix (system loopback)",
            "game (system loopback)",
            "Voice (Voice + Game)",
            "Microphone (Microphone)",
            "Speaker (Game)",
        ] {
            assert_eq!(parse_audio_handler_name(bad), None, "{bad:?}");
        }
    }
}
