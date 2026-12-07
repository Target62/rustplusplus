//! Audio track handler names: the role of each audio track and, for the Mix, which capture
//! sources it carries (ADR-0013 amendments 1–3, SEC-201/SEC-301/SEC-305). This makes every
//! clip file self-describing, so tools that only have the file (the upload strip,
//! [`super::probe_audio_tracks`], the server's file check) can decide without trusting library
//! metadata (SEC-212).
//!
//! The vocabulary itself lives in [`csl_contracts::audio_names`] (T2.32), shared with every
//! reader; this module only adapts it to the muxer's [`SourceSet`]. The names this writer
//! emits are pinned byte for byte by the tests below, so a contracts change cannot silently
//! alter the files the recorder writes.
//!
//! A bare `Mix` was written before SEC-201: its content is **unknown** (it may carry voice).
//! Any other name is unidentified. Only the exact canonical strings are accepted.

use csl_audio::SourceSet;
use csl_contracts::audio_names;
use csl_contracts::clip::AudioRole;

/// The `hdlr` name written for an audio track of `role` carrying `sources`
/// ([`audio_names::audio_track_handler_name`]). A separate track always carries its own role;
/// it is named by its role alone only when it carries nothing else (SEC-301: a Game track on
/// system loopback is `Game (system loopback)`). Called once per track when a clip's `moov` is
/// written, never per frame.
pub(crate) fn audio_handler_name(role: AudioRole, sources: SourceSet) -> String {
    // At most three sources: a stack array, no intermediate Vec.
    // INVARIANT: `SourceSet::roles` yields each of the three sources at most once.
    let mut buf = [AudioRole::Mix; 3];
    let mut n = 0;
    for r in sources.roles() {
        buf[n] = r;
        n += 1;
    }
    audio_names::audio_track_handler_name(role, &buf[..n])
}

/// Parse a name written by [`audio_handler_name`]: `Some((role, sources))`, where `sources` is
/// `None` for the legacy bare `Mix` (unknown content). `None` for any name this muxer does not
/// write (unidentified track); see [`audio_names::parse_audio_handler_name`].
pub(crate) fn parse_audio_handler_name(name: &str) -> Option<(AudioRole, Option<SourceSet>)> {
    audio_names::parse_audio_handler_name(name)
        .map(|n| (n.role, n.sources.map(SourceSet::from_iter)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every name this writer can put in a `hdlr` box, for all 4 roles x 8 source sets (bits:
    /// Game = 1, Voice = 2, Microphone = 4), pinned byte for byte. These strings are on disk in
    /// every clip ever recorded and are read back by the upload strip and the server's file
    /// check: a change here (or in `csl_contracts::audio_names`) is a file-format change and
    /// needs an ADR-0013 amendment.
    const WRITTEN: [(AudioRole, u8, &str); 32] = {
        use AudioRole::{Game, Microphone, Mix, Voice};
        [
            (Mix, 0b000, "Mix (none)"),
            (Mix, 0b001, "Mix (Game)"),
            (Mix, 0b010, "Mix (Voice)"),
            (Mix, 0b011, "Mix (Game + Voice)"),
            (Mix, 0b100, "Mix (Microphone)"),
            (Mix, 0b101, "Mix (Game + Microphone)"),
            (Mix, 0b110, "Mix (Voice + Microphone)"),
            (Mix, 0b111, "Mix (Game + Voice + Microphone)"),
            (Game, 0b000, "Game"),
            (Game, 0b001, "Game"),
            (Game, 0b010, "Game (system loopback)"),
            (Game, 0b011, "Game (system loopback)"),
            (Game, 0b100, "Game (Game + Microphone)"),
            (Game, 0b101, "Game (Game + Microphone)"),
            (Game, 0b110, "Game (Game + Voice + Microphone)"),
            (Game, 0b111, "Game (Game + Voice + Microphone)"),
            (Voice, 0b000, "Voice"),
            (Voice, 0b001, "Voice (Game + Voice)"),
            (Voice, 0b010, "Voice"),
            (Voice, 0b011, "Voice (Game + Voice)"),
            (Voice, 0b100, "Voice (Voice + Microphone)"),
            (Voice, 0b101, "Voice (Game + Voice + Microphone)"),
            (Voice, 0b110, "Voice (Voice + Microphone)"),
            (Voice, 0b111, "Voice (Game + Voice + Microphone)"),
            (Microphone, 0b000, "Microphone"),
            (Microphone, 0b001, "Microphone (Game + Microphone)"),
            (Microphone, 0b010, "Microphone (Voice + Microphone)"),
            (Microphone, 0b011, "Microphone (Game + Voice + Microphone)"),
            (Microphone, 0b100, "Microphone"),
            (Microphone, 0b101, "Microphone (Game + Microphone)"),
            (Microphone, 0b110, "Microphone (Voice + Microphone)"),
            (Microphone, 0b111, "Microphone (Game + Voice + Microphone)"),
        ]
    };

    #[test]
    fn written_names_are_pinned_byte_for_byte() {
        for (role, bits, want) in WRITTEN {
            let set = SourceSet::from_bits(bits);
            let name = audio_handler_name(role, set);
            assert_eq!(name.as_bytes(), want.as_bytes(), "{role:?} {bits:03b}");
            // Read back as the same role and the full set it carries (own role included).
            let carried = if role == AudioRole::Mix {
                set
            } else {
                set.union(SourceSet::only(role))
            };
            assert_eq!(parse_audio_handler_name(&name), Some((role, Some(carried))));
            // Readers that only have the file classify it as the clip metadata does.
            assert_eq!(
                audio_names::classify_audio_handler_name(&name).may_contain_private_audio(),
                carried.contains_private(),
                "{name}"
            );
        }
        // Exactly the contract's vocabulary: nothing written that readers do not recognise.
        let mut written: Vec<&str> = WRITTEN.iter().map(|w| w.2).collect();
        written.sort_unstable();
        written.dedup();
        let mut vocab = audio_names::audio_handler_vocabulary();
        vocab.sort_unstable();
        assert_eq!(written, vocab);
        // The SEC-301 alias is the contract's constant.
        assert_eq!(
            audio_handler_name(AudioRole::Game, csl_audio::route::SYSTEM_LOOPBACK_SOURCES),
            audio_names::GAME_SYSTEM_LOOPBACK_HANDLER_NAME
        );
    }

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
        for (r, name) in [
            (AudioRole::Game, "Game"),
            (AudioRole::Voice, "Voice"),
            (AudioRole::Microphone, "Microphone"),
        ] {
            assert_eq!(
                parse_audio_handler_name(name),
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
