//! Audio track handler names: the role of each audio track and, for the Mix, which capture
//! sources it carries (ADR-0013 amendment, SEC-201). This makes every clip file
//! self-describing, so tools that only have the file (the upload strip,
//! [`super::probe_audio_tracks`]) can decide without trusting library metadata (SEC-212).
//!
//! | Track | `hdlr` name |
//! |---|---|
//! | Mix | `Mix (Game)`, `Mix (Game + Voice)`, `Mix (Game + Voice + Microphone)`, `Mix (none)` |
//! | separate | `Game`, `Voice`, `Microphone` |
//!
//! A bare `Mix` was written before SEC-201: its content is **unknown** (it may carry voice).
//! Any other name is unidentified. Only the exact canonical strings are accepted.

use csl_audio::SourceSet;
use csl_contracts::clip::AudioRole;

fn label(role: AudioRole) -> &'static str {
    match role {
        AudioRole::Mix => "Mix",
        AudioRole::Game => "Game",
        AudioRole::Voice => "Voice",
        AudioRole::Microphone => "Microphone",
    }
}

/// The `hdlr` name written for an audio track of `role` carrying `sources` (ignored for the
/// separate tracks, which carry exactly their role).
pub(crate) fn audio_handler_name(role: AudioRole, sources: SourceSet) -> String {
    if role != AudioRole::Mix {
        return label(role).to_owned();
    }
    let list: Vec<&str> = sources.roles().map(label).collect();
    if list.is_empty() {
        "Mix (none)".to_owned()
    } else {
        format!("Mix ({})", list.join(" + "))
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
        _ => {
            let inner = name.strip_prefix("Mix (")?.strip_suffix(')')?;
            let mut set = SourceSet::EMPTY;
            if inner != "none" {
                for part in inner.split(" + ") {
                    let role = AudioRole::SOURCES.into_iter().find(|r| label(*r) == part)?;
                    set.insert(role);
                }
            }
            // Canonical form only (order, no duplicates, "none" only when empty).
            (audio_handler_name(AudioRole::Mix, set) == name).then_some((AudioRole::Mix, Some(set)))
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
        ] {
            assert_eq!(parse_audio_handler_name(bad), None, "{bad:?}");
        }
    }
}
